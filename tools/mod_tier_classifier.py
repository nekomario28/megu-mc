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
from collections import Counter, deque
from collections.abc import Iterable
from dataclasses import dataclass, field
from functools import lru_cache
import io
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
    "java/lang/Object": frozenset({"()V"}),
    "java/lang/ThreadLocal": frozenset({"()V"}),
    "java/lang/ref/WeakReference": frozenset({"(Ljava/lang/Object;)V"}),
    "java/lang/ref/SoftReference": frozenset({"(Ljava/lang/Object;)V"}),
    "java/lang/String": frozenset({
        "()V",
        "(Ljava/lang/String;)V",
        "([C)V",
        "([CII)V",
        "([III)V",
        "([B)V",
        "([BII)V",
        "([BLjava/nio/charset/Charset;)V",
        "([BIILjava/nio/charset/Charset;)V",
        "([BLjava/lang/String;)V",
        "([BIILjava/lang/String;)V",
        "(Ljava/lang/StringBuilder;)V",
        "(Ljava/lang/StringBuffer;)V",
    }),
    "java/util/ArrayList": frozenset({"()V", "(I)V", "(Ljava/util/Collection;)V"}),
    "java/util/Vector": frozenset({"()V", "(I)V", "(II)V", "(Ljava/util/Collection;)V"}),
    "java/util/Stack": frozenset({"()V"}),
    "com/google/gson/JsonParser": frozenset({"()V"}),
    "java/util/LinkedList": frozenset({"()V", "(Ljava/util/Collection;)V", "([Ljava/lang/Object;)V"}),
    "java/util/concurrent/CopyOnWriteArrayList": frozenset({"()V", "(Ljava/util/Collection;)V", "([Ljava/lang/Object;)V"}),
    "java/util/HashMap": frozenset({"()V", "(I)V", "(IF)V", "(IFI)V", "(Ljava/util/Map;)V"}),
    "java/util/LinkedHashMap": frozenset({"()V", "(I)V", "(IF)V", "(IFZ)V", "(IFI)V", "(Ljava/util/Map;)V"}),
    "java/util/IdentityHashMap": frozenset({"()V", "(I)V", "(IF)V", "(IFI)V", "(Ljava/util/Map;)V"}),
    "java/util/WeakHashMap": frozenset({"()V", "(I)V", "(IF)V", "(IFI)V", "(Ljava/util/Map;)V"}),
    "java/util/concurrent/ConcurrentHashMap": frozenset({"()V", "(I)V", "(IF)V", "(IFI)V", "(Ljava/util/Map;)V"}),
    "java/util/TreeMap": frozenset({"()V", "(Ljava/util/Comparator;)V", "(Ljava/util/Map;)V", "(Ljava/util/SortedMap;)V"}),
    "java/util/concurrent/ConcurrentSkipListMap": frozenset({"()V", "(Ljava/util/Comparator;)V", "(Ljava/util/Map;)V", "(Ljava/util/SortedMap;)V"}),
    "java/util/EnumMap": frozenset({"(Ljava/lang/Class;)V", "(Ljava/util/EnumMap;)V", "(Ljava/util/Map;)V"}),
    "java/util/HashSet": frozenset({"()V", "(I)V", "(IF)V", "(Ljava/util/Collection;)V"}),
    "java/util/LinkedHashSet": frozenset({"()V", "(I)V", "(IF)V", "(Ljava/util/Collection;)V"}),
    "java/util/concurrent/CopyOnWriteArraySet": frozenset({"()V", "(I)V", "(IF)V", "(Ljava/util/Collection;)V"}),
    "java/util/TreeSet": frozenset({"()V", "(Ljava/util/Comparator;)V", "(Ljava/util/Collection;)V", "(Ljava/util/SortedSet;)V"}),
    "java/util/concurrent/ConcurrentSkipListSet": frozenset({"()V", "(Ljava/util/Comparator;)V", "(Ljava/util/Collection;)V", "(Ljava/util/SortedSet;)V"}),
    "java/util/ArrayDeque": frozenset({"()V", "(I)V", "(Ljava/util/Collection;)V", "(Ljava/util/Comparator;)V", "(ILjava/util/Comparator;)V"}),
    "java/util/PriorityQueue": frozenset({"()V", "(I)V", "(Ljava/util/Collection;)V", "(Ljava/util/Comparator;)V", "(ILjava/util/Comparator;)V"}),
    "java/util/concurrent/ConcurrentLinkedQueue": frozenset({"()V", "(I)V", "(Ljava/util/Collection;)V", "(Ljava/util/Comparator;)V", "(ILjava/util/Comparator;)V"}),
    "java/util/concurrent/ConcurrentLinkedDeque": frozenset({"()V", "(I)V", "(Ljava/util/Collection;)V", "(Ljava/util/Comparator;)V", "(ILjava/util/Comparator;)V"}),
    "java/util/BitSet": frozenset({"()V", "(I)V"}),
    "java/util/StringJoiner": frozenset({"(Ljava/lang/CharSequence;)V", "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;Ljava/lang/CharSequence;)V"}),
    "java/util/Random": frozenset({"()V", "(J)V"}),
    "java/util/UUID": frozenset({"(JJ)V"}),
    "java/math/BigInteger": frozenset({"(Ljava/lang/String;)V", "(Ljava/lang/String;I)V", "([B)V"}),
    "java/math/BigDecimal": frozenset({
        "(Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/math/MathContext;)V",
        "([C)V",
        "([CII)V",
        "(D)V",
        "(I)V",
        "(J)V",
        "(Ljava/math/BigInteger;)V",
    }),
    "java/math/MathContext": frozenset({"(I)V", "(ILjava/math/RoundingMode;)V", "(Ljava/lang/String;)V"}),
    "java/util/Observable": frozenset({"()V"}),
    "java/util/Hashtable": frozenset({"()V", "(I)V", "(IF)V", "(Ljava/util/Map;)V"}),
    "java/util/Properties": frozenset({"()V", "(I)V", "(Ljava/util/Properties;)V"}),
    "java/util/concurrent/atomic/AtomicInteger": frozenset({"()V", "(I)V"}),
    "java/util/concurrent/atomic/AtomicLong": frozenset({"()V", "(J)V"}),
    "java/util/concurrent/atomic/AtomicBoolean": frozenset({"()V", "(Z)V"}),
    "java/util/concurrent/atomic/AtomicReference": frozenset({"()V", "(Ljava/lang/Object;)V"}),
    "java/util/concurrent/atomic/LongAdder": frozenset({"()V"}),
    "java/util/concurrent/atomic/DoubleAdder": frozenset({"()V"}),
    "com/google/gson/reflect/TypeToken": frozenset({"()V"}),
    "java/io/ByteArrayInputStream": frozenset({"([B)V", "([BII)V"}),
    "java/io/ByteArrayOutputStream": frozenset({"()V", "(I)V"}),
    "java/io/DataInputStream": frozenset({"(Ljava/io/InputStream;)V"}),
    "java/io/DataOutputStream": frozenset({"(Ljava/io/OutputStream;)V"}),
    "java/io/StringWriter": frozenset({"()V", "(I)V"}),
    "java/io/StringReader": frozenset({"(Ljava/lang/String;)V"}),
    "java/io/BufferedReader": frozenset({"(Ljava/io/Reader;)V", "(Ljava/io/Reader;I)V"}),
    "java/io/BufferedWriter": frozenset({"(Ljava/io/Writer;)V", "(Ljava/io/Writer;I)V"}),
    "java/io/InputStreamReader": frozenset({
        "(Ljava/io/InputStream;)V",
        "(Ljava/io/InputStream;Ljava/lang/String;)V",
        "(Ljava/io/InputStream;Ljava/nio/charset/Charset;)V",
        "(Ljava/io/InputStream;Ljava/nio/charset/CharsetDecoder;)V",
    }),
    "java/io/OutputStreamWriter": frozenset({
        "(Ljava/io/OutputStream;)V",
        "(Ljava/io/OutputStream;Ljava/lang/String;)V",
        "(Ljava/io/OutputStream;Ljava/nio/charset/Charset;)V",
        "(Ljava/io/OutputStream;Ljava/nio/charset/CharsetEncoder;)V",
    }),
    "java/io/BufferedInputStream": frozenset({"(Ljava/io/InputStream;)V", "(Ljava/io/InputStream;I)V"}),
    "java/io/BufferedOutputStream": frozenset({"(Ljava/io/OutputStream;)V", "(Ljava/io/OutputStream;I)V"}),
    "java/io/FilterInputStream": frozenset({"(Ljava/io/InputStream;)V"}),
    "java/io/FilterOutputStream": frozenset({"(Ljava/io/OutputStream;)V"}),
    "java/io/PrintWriter": frozenset({
        "(Ljava/io/Writer;)V",
        "(Ljava/io/Writer;Z)V",
        "(Ljava/io/OutputStream;)V",
        "(Ljava/io/OutputStream;Z)V",
        "(Ljava/io/OutputStream;ZLjava/nio/charset/Charset;)V",
    }),
    "java/io/PrintStream": frozenset({
        "(Ljava/io/OutputStream;)V",
        "(Ljava/io/OutputStream;Z)V",
        "(Ljava/io/OutputStream;ZLjava/lang/String;)V",
        "(Ljava/io/OutputStream;ZLjava/nio/charset/Charset;)V",
    }),
    "java/io/IOException": _STD_THROWABLE_CTORS,
    "java/io/EOFException": _STD_THROWABLE_CTORS,
    "java/io/FileNotFoundException": _STD_THROWABLE_CTORS,
    "java/io/UncheckedIOException": _STD_THROWABLE_CTORS,
    "java/io/UnsupportedEncodingException": _STD_THROWABLE_CTORS,
    "java/io/UTFDataFormatException": _STD_THROWABLE_CTORS,
    "io/netty/handler/codec/DecoderException": _STD_THROWABLE_CTORS,
    "io/netty/handler/codec/EncoderException": _STD_THROWABLE_CTORS,
    "io/netty/handler/codec/CodecException": _STD_THROWABLE_CTORS,
    "java/util/GregorianCalendar": frozenset({"()V", "(III)V", "(IIIII)V", "(IIIIII)V", "(Ljava/util/TimeZone;)V", "(Ljava/util/Locale;)V", "(Ljava/util/TimeZone;Ljava/util/Locale;)V"}),
    "oshi/util/tuples/Pair": frozenset({"(Ljava/lang/Object;Ljava/lang/Object;)V"}),
    "oshi/util/tuples/Triplet": frozenset({"(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V"}),
    "oshi/util/tuples/Quartet": frozenset({"(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V"}),
    "oshi/util/tuples/Quintet": frozenset({"(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V"}),
    "java/lang/ArrayIndexOutOfBoundsException": _STD_THROWABLE_CTORS | frozenset({"(I)V"}),
    "java/lang/StringIndexOutOfBoundsException": _STD_THROWABLE_CTORS | frozenset({"(I)V"}),
    "java/util/ConcurrentModificationException": _STD_THROWABLE_CTORS,
    "java/lang/NegativeArraySizeException": _STD_THROWABLE_CTORS,
    "java/lang/ArrayStoreException": _STD_THROWABLE_CTORS,
    "java/lang/IllegalMonitorStateException": _STD_THROWABLE_CTORS,
    "java/lang/SecurityException": _STD_THROWABLE_CTORS,
    "java/lang/IllegalAccessError": _STD_THROWABLE_CTORS,
    "java/lang/NoSuchMethodError": _STD_THROWABLE_CTORS,
    "java/lang/AbstractMethodError": _STD_THROWABLE_CTORS,
    "java/lang/IncompatibleClassChangeError": _STD_THROWABLE_CTORS,
    "com/mojang/authlib/GameProfile": frozenset({"(Ljava/util/UUID;Ljava/lang/String;)V"}),
    "java/lang/StringBuilder": frozenset({
        "()V",
        "(I)V",
        "(Ljava/lang/String;)V",
        "(Ljava/lang/CharSequence;)V",
    }),
    "java/lang/StringBuffer": frozenset({
        "()V",
        "(I)V",
        "(Ljava/lang/String;)V",
        "(Ljava/lang/CharSequence;)V",
    }),
    "java/lang/Throwable": _STD_THROWABLE_CTORS | frozenset({"(Ljava/lang/String;Ljava/lang/Throwable;ZZ)V"}),
    "java/lang/Exception": _STD_THROWABLE_CTORS | frozenset({"(Ljava/lang/String;Ljava/lang/Throwable;ZZ)V"}),
    "java/lang/RuntimeException": _STD_THROWABLE_CTORS | frozenset({"(Ljava/lang/String;Ljava/lang/Throwable;ZZ)V"}),
    "java/lang/Error": _STD_THROWABLE_CTORS | frozenset({"(Ljava/lang/String;Ljava/lang/Throwable;ZZ)V"}),
    "java/lang/IllegalArgumentException": _STD_THROWABLE_CTORS,
    "java/lang/IllegalStateException": _STD_THROWABLE_CTORS,
    "java/lang/NullPointerException": _STD_THROWABLE_CTORS,
    "java/lang/UnsupportedOperationException": _STD_THROWABLE_CTORS,
    "java/lang/IndexOutOfBoundsException": _STD_THROWABLE_CTORS,
    "java/lang/ArithmeticException": _STD_THROWABLE_CTORS,
    "java/lang/ClassCastException": _STD_THROWABLE_CTORS,
    "java/lang/NumberFormatException": _STD_THROWABLE_CTORS,
    "java/lang/MatchException": _STD_THROWABLE_CTORS,
    "java/lang/ClassNotFoundException": _STD_THROWABLE_CTORS,
    "java/lang/IllegalAccessException": _STD_THROWABLE_CTORS,
    "java/util/NoSuchElementException": _STD_THROWABLE_CTORS,
    "java/lang/reflect/InvocationTargetException": _STD_THROWABLE_CTORS | frozenset({"(Ljava/lang/Throwable;Ljava/lang/String;)V"}),
    "java/lang/reflect/UndeclaredThrowableException": _STD_THROWABLE_CTORS | frozenset({"(Ljava/lang/Throwable;Ljava/lang/String;)V"}),
    "java/nio/channels/ClosedChannelException": _STD_THROWABLE_CTORS,
    "java/nio/channels/ClosedByInterruptException": _STD_THROWABLE_CTORS,
    "java/nio/channels/AsynchronousCloseException": _STD_THROWABLE_CTORS,
    "java/io/InterruptedIOException": _STD_THROWABLE_CTORS,
    "java/io/CharConversionException": _STD_THROWABLE_CTORS,
    "java/io/SyncFailedException": _STD_THROWABLE_CTORS,
    "java/nio/charset/CharacterCodingException": _STD_THROWABLE_CTORS,
    "java/nio/charset/MalformedInputException": _STD_THROWABLE_CTORS | frozenset({"(I)V"}),
    "java/nio/charset/UnmappableCharacterException": _STD_THROWABLE_CTORS | frozenset({"(I)V"}),
    "java/net/MalformedURLException": _STD_THROWABLE_CTORS,
    "java/net/SocketTimeoutException": _STD_THROWABLE_CTORS,
    "java/net/SocketException": _STD_THROWABLE_CTORS,
    "java/net/ConnectException": _STD_THROWABLE_CTORS,
    "java/net/UnknownHostException": _STD_THROWABLE_CTORS,
    "java/lang/OutOfMemoryError": _STD_THROWABLE_CTORS,
    "java/lang/StackOverflowError": _STD_THROWABLE_CTORS,
    "java/lang/NoClassDefFoundError": _STD_THROWABLE_CTORS,
    "java/lang/ExceptionInInitializerError": _STD_THROWABLE_CTORS,
    "java/lang/LinkageError": _STD_THROWABLE_CTORS,
    "java/lang/VirtualMachineError": _STD_THROWABLE_CTORS,
    "java/lang/UnsatisfiedLinkError": _STD_THROWABLE_CTORS,
    "java/lang/NoSuchFieldError": _STD_THROWABLE_CTORS,
    "java/lang/ClassFormatError": _STD_THROWABLE_CTORS,
    "java/lang/VerifyError": _STD_THROWABLE_CTORS,
    "java/lang/BootstrapMethodError": _STD_THROWABLE_CTORS,
    "java/sql/SQLException": frozenset({
        "()V",
        "(Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/lang/String;I)V",
        "(Ljava/lang/Throwable;)V",
        "(Ljava/lang/String;Ljava/lang/Throwable;)V",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/Throwable;)V",
        "(Ljava/lang/String;Ljava/lang/String;ILjava/lang/Throwable;)V",
    }),
    "java/sql/SQLFeatureNotSupportedException": frozenset({
        "()V",
        "(Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/lang/String;I)V",
        "(Ljava/lang/Throwable;)V",
        "(Ljava/lang/String;Ljava/lang/Throwable;)V",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/Throwable;)V",
        "(Ljava/lang/String;Ljava/lang/String;ILjava/lang/Throwable;)V",
    }),
    "java/util/AbstractMap$SimpleEntry": frozenset({
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        "(Ljava/util/Map$Entry;)V",
    }),
    "java/util/AbstractMap$SimpleImmutableEntry": frozenset({
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        "(Ljava/util/Map$Entry;)V",
    }),
    "java/awt/Point": frozenset({"()V", "(II)V", "(Ljava/awt/Point;)V"}),
    "java/util/zip/CRC32": frozenset({"()V"}),
    "java/util/Locale": frozenset({
        "(Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
    }),
    "com/google/gson/GsonBuilder": frozenset({"()V"}),
    "com/google/gson/Gson": frozenset({"()V"}),
    "java/util/concurrent/CompletableFuture": frozenset({"()V"}),
    "java/util/concurrent/locks/ReentrantLock": frozenset({"()V", "(Z)V"}),
    "java/util/concurrent/locks/ReentrantReadWriteLock": frozenset({"()V", "(Z)V"}),
    "java/util/concurrent/locks/StampedLock": frozenset({"()V"}),
    "java/awt/Color": frozenset({
        "(I)V",
        "(IZ)V",
        "(III)V",
        "(IIII)V",
        "(FFF)V",
        "(FFFF)V",
    }),
    "java/text/DecimalFormat": frozenset({
        "()V",
        "(Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/text/DecimalFormatSymbols;)V",
    }),
    "java/text/SimpleDateFormat": frozenset({"()V", "(Ljava/lang/String;)V", "(Ljava/lang/String;Ljava/util/Locale;)V"}),
    "java/util/Date": frozenset({"()V", "(J)V"}),
    "java/net/URI": frozenset({
        "(Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ILjava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
    }),
    "java/net/URISyntaxException": frozenset({
        "(Ljava/lang/String;Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/lang/String;I)V",
    }),
    "com/google/common/util/concurrent/AtomicDouble": frozenset({"()V", "(D)V"}),
    "java/util/regex/PatternSyntaxException": frozenset({"(Ljava/lang/String;Ljava/lang/String;I)V"}),
    "java/util/concurrent/ExecutionException": _STD_THROWABLE_CTORS,
    "java/util/concurrent/TimeoutException": _STD_THROWABLE_CTORS,
    "java/util/concurrent/CancellationException": _STD_THROWABLE_CTORS,
    "java/util/concurrent/CompletionException": _STD_THROWABLE_CTORS,
    "java/util/concurrent/RejectedExecutionException": _STD_THROWABLE_CTORS,
    "java/util/MissingResourceException": frozenset({
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
    }),
    "java/text/MessageFormat": frozenset({
        "(Ljava/lang/String;)V",
        "(Ljava/lang/String;Ljava/util/Locale;)V",
    }),
    "io/netty/util/concurrent/FastThreadLocal": frozenset({"()V"}),
    "com/google/common/collect/ImmutableList$Builder": frozenset({"()V", "(I)V"}),
    "com/google/common/collect/ImmutableSet$Builder": frozenset({"()V", "(I)V"}),
    "com/google/common/collect/ImmutableMap$Builder": frozenset({"()V", "(I)V"}),
    "com/google/common/collect/ImmutableBiMap$Builder": frozenset({"()V", "(I)V"}),
    "com/google/common/collect/ImmutableSortedSet$Builder": frozenset({"(Ljava/util/Comparator;)V"}),
    "com/google/common/collect/ImmutableSortedMap$Builder": frozenset({"(Ljava/util/Comparator;)V"}),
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
    ("com/google/common/base/Supplier", "get", "()Ljava/lang/Object;"),
    ("com/google/common/base/Function", "apply", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    ("com/google/common/base/Predicate", "apply", "(Ljava/lang/Object;)Z"),
    ("com/google/common/base/Predicate", "test", "(Ljava/lang/Object;)Z"),
    ("net/minecraft/util/TimeSource$NanoTimeSource", "getAsLong", "()J"),
    ("org/apache/logging/log4j/util/TriConsumer", "accept", "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V"),
})

_COLLECTION_OWNERS = frozenset({
    "java/util/AbstractCollection",
    "java/util/AbstractList",
    "java/util/AbstractSequentialList",
    "java/util/AbstractSet",
    "java/util/AbstractQueue",
    "java/util/List",
    "java/util/ArrayList",
    "java/util/LinkedList",
    "java/util/Vector",
    "java/util/Stack",
    "java/util/concurrent/CopyOnWriteArrayList",
    "java/util/Set",
    "java/util/HashSet",
    "java/util/LinkedHashSet",
    "java/util/TreeSet",
    "java/util/SortedSet",
    "java/util/NavigableSet",
    "java/util/EnumSet",
    "java/util/concurrent/CopyOnWriteArraySet",
    "java/util/concurrent/ConcurrentSkipListSet",
    "java/util/concurrent/ConcurrentHashMap$KeySetView",
    "java/util/Queue",
    "java/util/Deque",
    "java/util/ArrayDeque",
    "java/util/PriorityQueue",
    "java/util/concurrent/ConcurrentLinkedQueue",
    "java/util/concurrent/ConcurrentLinkedDeque",
    "java/util/Collection",
    "java/lang/Iterable",
})
_LIST_OWNERS = frozenset({
    "java/util/AbstractList",
    "java/util/AbstractSequentialList",
    "java/util/List",
    "java/util/ArrayList",
    "java/util/LinkedList",
    "java/util/Vector",
    "java/util/Stack",
    "java/util/concurrent/CopyOnWriteArrayList",
})
_MAP_OWNERS = frozenset({
    "java/util/AbstractMap",
    "java/util/Map",
    "java/util/HashMap",
    "java/util/LinkedHashMap",
    "java/util/TreeMap",
    "java/util/SortedMap",
    "java/util/NavigableMap",
    "java/util/EnumMap",
    "java/util/IdentityHashMap",
    "java/util/WeakHashMap",
    "java/util/Hashtable",
    "java/util/Properties",
    "java/util/concurrent/ConcurrentMap",
    "java/util/concurrent/ConcurrentHashMap",
    "java/util/concurrent/ConcurrentSkipListMap",
    "com/google/common/collect/BiMap",
    "com/google/common/collect/HashBiMap",
    "com/google/common/collect/ImmutableBiMap",
})
_THROWABLE_OWNERS = frozenset({
    "java/lang/Throwable",
    "java/lang/Exception",
    "java/lang/RuntimeException",
    "java/lang/IllegalArgumentException",
    "java/lang/IllegalStateException",
    "java/lang/NullPointerException",
    "java/lang/UnsupportedOperationException",
    "java/lang/IndexOutOfBoundsException",
    "java/lang/ArrayIndexOutOfBoundsException",
    "java/lang/StringIndexOutOfBoundsException",
    "java/lang/ArithmeticException",
    "java/lang/ClassCastException",
    "java/lang/NumberFormatException",
    "java/lang/NegativeArraySizeException",
    "java/lang/ArrayStoreException",
    "java/lang/IllegalMonitorStateException",
    "java/lang/SecurityException",
    "java/lang/MatchException",
    "java/lang/ClassNotFoundException",
    "java/lang/IllegalAccessException",
    "java/util/ConcurrentModificationException",
    "java/util/NoSuchElementException",
    "java/io/IOException",
    "java/io/EOFException",
    "java/io/FileNotFoundException",
    "java/io/UncheckedIOException",
    "java/io/UnsupportedEncodingException",
    "java/io/UTFDataFormatException",
    "java/io/InterruptedIOException",
    "java/io/CharConversionException",
    "java/io/SyncFailedException",
    "java/nio/charset/CharacterCodingException",
    "java/nio/charset/MalformedInputException",
    "java/nio/charset/UnmappableCharacterException",
    "java/nio/channels/ClosedChannelException",
    "java/nio/channels/ClosedByInterruptException",
    "java/nio/channels/AsynchronousCloseException",
    "java/net/MalformedURLException",
    "java/net/SocketTimeoutException",
    "java/net/SocketException",
    "java/net/ConnectException",
    "java/net/UnknownHostException",
    "java/sql/SQLException",
    "java/sql/SQLFeatureNotSupportedException",
    "java/lang/reflect/InvocationTargetException",
    "java/lang/reflect/UndeclaredThrowableException",
    "java/lang/OutOfMemoryError",
    "java/lang/StackOverflowError",
    "java/lang/NoClassDefFoundError",
    "java/lang/ExceptionInInitializerError",
    "java/lang/LinkageError",
    "java/lang/VirtualMachineError",
    "java/lang/UnsatisfiedLinkError",
    "java/lang/NoSuchFieldError",
    "java/lang/ClassFormatError",
    "java/lang/VerifyError",
    "java/lang/BootstrapMethodError",
    "io/netty/handler/codec/DecoderException",
    "io/netty/handler/codec/EncoderException",
    "io/netty/handler/codec/CodecException",
    "java/lang/Error",
    "java/lang/AssertionError",
    "java/lang/IllegalAccessError",
    "java/lang/NoSuchMethodError",
    "java/lang/AbstractMethodError",
    "java/lang/IncompatibleClassChangeError",
    "java/net/URISyntaxException",
    "java/util/regex/PatternSyntaxException",
    "java/util/MissingResourceException",
    "java/util/concurrent/ExecutionException",
    "java/util/concurrent/TimeoutException",
    "java/util/concurrent/CancellationException",
    "java/util/concurrent/CompletionException",
    "java/util/concurrent/RejectedExecutionException",
})

_COLLECTION_INSTANCE_METHODS = frozenset({
    ("add", "(Ljava/lang/Object;)Z"),
    ("addAll", "(Ljava/util/Collection;)Z"),
    ("remove", "(Ljava/lang/Object;)Z"),
    ("removeAll", "(Ljava/util/Collection;)Z"),
    ("retainAll", "(Ljava/util/Collection;)Z"),
    ("size", "()I"),
    ("isEmpty", "()Z"),
    ("contains", "(Ljava/lang/Object;)Z"),
    ("clear", "()V"),
    ("iterator", "()Ljava/util/Iterator;"),
    ("stream", "()Ljava/util/stream/Stream;"),
    ("parallelStream", "()Ljava/util/stream/Stream;"),
    ("spliterator", "()Ljava/util/Spliterator;"),
    ("forEach", "(Ljava/util/function/Consumer;)V"),
    ("removeIf", "(Ljava/util/function/Predicate;)Z"),
    ("toArray", "()[Ljava/lang/Object;"),
    ("toArray", "([Ljava/lang/Object;)[Ljava/lang/Object;"),
    ("toArray", "(Ljava/util/function/IntFunction;)[Ljava/lang/Object;"),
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
    ("getFirst", "()Ljava/lang/Object;"),
    ("getLast", "()Ljava/lang/Object;"),
    ("removeFirst", "()Ljava/lang/Object;"),
    ("removeLast", "()Ljava/lang/Object;"),
    ("addFirst", "(Ljava/lang/Object;)V"),
    ("addLast", "(Ljava/lang/Object;)V"),
    ("addAll", "(ILjava/util/Collection;)Z"),
    ("replaceAll", "(Ljava/util/function/UnaryOperator;)V"),
    ("reversed", "()Ljava/util/List;"),
    ("reversed", "()Ljava/util/SequencedCollection;"),
    ("reversed", "()Ljava/util/Deque;"),
    ("peek", "()Ljava/lang/Object;"),
    ("peekFirst", "()Ljava/lang/Object;"),
    ("peekLast", "()Ljava/lang/Object;"),
    ("element", "()Ljava/lang/Object;"),
    ("poll", "()Ljava/lang/Object;"),
    ("pollFirst", "()Ljava/lang/Object;"),
    ("pollLast", "()Ljava/lang/Object;"),
    ("pop", "()Ljava/lang/Object;"),
    ("remove", "()Ljava/lang/Object;"),
    ("push", "(Ljava/lang/Object;)V"),
    ("offer", "(Ljava/lang/Object;)Z"),
    ("offerFirst", "(Ljava/lang/Object;)Z"),
    ("offerLast", "(Ljava/lang/Object;)Z"),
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
    ("getLocalizedMessage", "()Ljava/lang/String;"),
    ("getCause", "()Ljava/lang/Throwable;"),
    ("initCause", "(Ljava/lang/Throwable;)Ljava/lang/Throwable;"),
    ("addSuppressed", "(Ljava/lang/Throwable;)V"),
    ("getSuppressed", "()[Ljava/lang/Throwable;"),
    ("printStackTrace", "()V"),
    ("printStackTrace", "(Ljava/io/PrintStream;)V"),
    ("printStackTrace", "(Ljava/io/PrintWriter;)V"),
    ("getStackTrace", "()[Ljava/lang/StackTraceElement;"),
    ("fillInStackTrace", "()Ljava/lang/Throwable;"),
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
    (False, "java/util/stream/Stream", "reduce", "(Ljava/lang/Object;Ljava/util/function/BiFunction;Ljava/util/function/BinaryOperator;)Ljava/lang/Object;"),
    (False, "java/util/stream/Stream", "min", "(Ljava/util/Comparator;)Ljava/util/Optional;"),
    (False, "java/util/stream/Stream", "max", "(Ljava/util/Comparator;)Ljava/util/Optional;"),
    (False, "java/util/stream/IntStream", "map", "(Ljava/util/function/IntUnaryOperator;)Ljava/util/stream/IntStream;"),
    (False, "java/util/stream/IntStream", "filter", "(Ljava/util/function/IntPredicate;)Ljava/util/stream/IntStream;"),
    (False, "java/util/stream/IntStream", "boxed", "()Ljava/util/stream/Stream;"),
    (False, "java/util/stream/IntStream", "mapToObj", "(Ljava/util/function/IntFunction;)Ljava/util/stream/Stream;"),
    (False, "java/util/stream/IntStream", "sum", "()I"),
    (False, "java/util/stream/IntStream", "count", "()J"),
    (False, "java/util/stream/IntStream", "max", "()Ljava/util/OptionalInt;"),
    (False, "java/util/stream/IntStream", "min", "()Ljava/util/OptionalInt;"),
    (False, "java/util/stream/IntStream", "average", "()Ljava/util/OptionalDouble;"),
    (False, "java/util/stream/IntStream", "findFirst", "()Ljava/util/OptionalInt;"),
    (False, "java/util/stream/IntStream", "findAny", "()Ljava/util/OptionalInt;"),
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
            "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V",
            "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V",
            "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V",
            "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V",
            "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V",
            "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V",
            "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V",
            "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V",
            "(Lorg/slf4j/Marker;Ljava/lang/String;)V",
            "(Lorg/slf4j/Marker;Ljava/lang/String;Ljava/lang/Object;)V",
            "(Lorg/slf4j/Marker;Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V",
            "(Lorg/slf4j/Marker;Ljava/lang/String;[Ljava/lang/Object;)V",
            "(Lorg/slf4j/Marker;Ljava/lang/String;Ljava/lang/Throwable;)V",
            "(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;)V",
            "(Lorg/apache/logging/log4j/Marker;Ljava/lang/Object;)V",
            "(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;Ljava/lang/Object;)V",
            "(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V",
            "(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;[Ljava/lang/Object;)V",
            "(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;Ljava/lang/Throwable;)V",
            "(Lorg/apache/logging/log4j/util/Supplier;)V",
            "(Ljava/lang/String;[Lorg/apache/logging/log4j/util/Supplier;)V",
        )
    ],
    *[
        (False, "org/apache/logging/log4j/Logger", "log", desc)
        for desc in (
            "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;)V",
            "(Lorg/apache/logging/log4j/Level;Ljava/lang/Object;)V",
            "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;Ljava/lang/Object;)V",
            "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V",
            "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;[Ljava/lang/Object;)V",
            "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;Ljava/lang/Throwable;)V",
            "(Lorg/apache/logging/log4j/Level;Ljava/lang/Object;Ljava/lang/Throwable;)V",
            "(Lorg/apache/logging/log4j/Level;Lorg/apache/logging/log4j/Marker;Ljava/lang/String;)V",
            "(Lorg/apache/logging/log4j/Level;Lorg/apache/logging/log4j/Marker;Ljava/lang/String;[Ljava/lang/Object;)V",
            "(Lorg/apache/logging/log4j/Level;Lorg/apache/logging/log4j/Marker;Ljava/lang/String;Ljava/lang/Throwable;)V",
        )
    ],
    (False, "org/apache/logging/log4j/Logger", "printf", "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;[Ljava/lang/Object;)V"),
    (False, "org/apache/logging/log4j/Logger", "catching", "(Ljava/lang/Throwable;)V"),
    (False, "org/apache/logging/log4j/Logger", "catching", "(Lorg/apache/logging/log4j/Level;Ljava/lang/Throwable;)V"),
    (False, "org/apache/logging/log4j/Logger", "throwing", "(Ljava/lang/Throwable;)Ljava/lang/Throwable;"),
    (False, "org/apache/logging/log4j/Logger", "throwing", "(Lorg/apache/logging/log4j/Level;Ljava/lang/Throwable;)Ljava/lang/Throwable;"),
    (False, "org/apache/logging/log4j/Logger", "isEnabled", "(Lorg/apache/logging/log4j/Level;)Z"),
    (False, "org/apache/logging/log4j/Logger", "isEnabled", "(Lorg/apache/logging/log4j/Level;Lorg/apache/logging/log4j/Marker;)Z"),
    (True, "org/apache/logging/log4j/MarkerManager", "getMarker", "(Ljava/lang/String;)Lorg/apache/logging/log4j/Marker;"),
    (False, "org/apache/logging/log4j/Marker", "getName", "()Ljava/lang/String;"),
    *[
        (False, "org/slf4j/Logger", m, "()Lorg/slf4j/spi/LoggingEventBuilder;")
        for m in ("atInfo", "atWarn", "atError", "atDebug", "atTrace")
    ],
    (False, "org/slf4j/Logger", "atLevel", "(Lorg/slf4j/event/Level;)Lorg/slf4j/spi/LoggingEventBuilder;"),
    (False, "org/slf4j/Logger", "isEnabledForLevel", "(Lorg/slf4j/event/Level;)Z"),
    (False, "org/slf4j/spi/LoggingEventBuilder", "log", "(Ljava/lang/String;)V"),
    (False, "org/slf4j/spi/LoggingEventBuilder", "log", "(Ljava/lang/String;Ljava/lang/Object;)V"),
    (False, "org/slf4j/spi/LoggingEventBuilder", "log", "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V"),
    (False, "org/slf4j/spi/LoggingEventBuilder", "log", "(Ljava/lang/String;[Ljava/lang/Object;)V"),
    (False, "org/slf4j/spi/LoggingEventBuilder", "setCause", "(Ljava/lang/Throwable;)Lorg/slf4j/spi/LoggingEventBuilder;"),
    (False, "org/slf4j/spi/LoggingEventBuilder", "addArgument", "(Ljava/lang/Object;)Lorg/slf4j/spi/LoggingEventBuilder;"),
    (False, "org/slf4j/spi/LoggingEventBuilder", "addKeyValue", "(Ljava/lang/String;Ljava/lang/Object;)Lorg/slf4j/spi/LoggingEventBuilder;"),
    (False, "org/slf4j/spi/LoggingEventBuilder", "addMarker", "(Lorg/slf4j/Marker;)Lorg/slf4j/spi/LoggingEventBuilder;"),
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
    # --- Pure bounded java/util/logging/Logger sink + Logger.getName ---
    (True, "java/util/logging/Logger", "getLogger", "(Ljava/lang/String;)Ljava/util/logging/Logger;"),
    *[
        (False, "java/util/logging/Logger", lvl, desc)
        for lvl in ("info", "warning", "severe", "config", "fine", "finer", "finest")
        for desc in ("(Ljava/lang/String;)V", "(Ljava/util/function/Supplier;)V")
    ],
    (False, "java/util/logging/Logger", "log", "(Ljava/util/logging/Level;Ljava/lang/String;)V"),
    (False, "java/util/logging/Logger", "log", "(Ljava/util/logging/Level;Ljava/util/function/Supplier;)V"),
    (False, "java/util/logging/Logger", "log", "(Ljava/util/logging/Level;Ljava/lang/String;Ljava/lang/Object;)V"),
    (False, "java/util/logging/Logger", "log", "(Ljava/util/logging/Level;Ljava/lang/String;[Ljava/lang/Object;)V"),
    (False, "java/util/logging/Logger", "log", "(Ljava/util/logging/Level;Ljava/lang/String;Ljava/lang/Throwable;)V"),
    (False, "java/util/logging/Logger", "isLoggable", "(Ljava/util/logging/Level;)Z"),
    (False, "java/util/logging/Logger", "getName", "()Ljava/lang/String;"),
    (False, "org/slf4j/Logger", "getName", "()Ljava/lang/String;"),
    (False, "org/apache/logging/log4j/Logger", "getName", "()Ljava/lang/String;"),
    # --- Pure bounded net/minecraft/Util intrinsics (never IO/threadpool/process) ---
    (True, "net/minecraft/Util", "make", "(Ljava/lang/Object;Ljava/util/function/Consumer;)Ljava/lang/Object;"),
    (True, "net/minecraft/Util", "make", "(Ljava/util/function/Supplier;)Ljava/lang/Object;"),
    (True, "net/minecraft/Util", "makeDescriptionId", "(Ljava/lang/String;Lnet/minecraft/resources/ResourceLocation;)Ljava/lang/String;"),
    (True, "net/minecraft/Util", "copyAndAdd", "(Ljava/util/List;Ljava/lang/Object;)Ljava/util/List;"),
    (True, "net/minecraft/Util", "toMutableList", "()Ljava/util/stream/Collector;"),
    (True, "net/minecraft/Util", "getMillis", "()J"),
    (True, "net/minecraft/Util", "getNanos", "()J"),
    (True, "net/minecraft/Util", "getEpochMillis", "()J"),
    # --- Hook-local single-threaded ThreadLocal, Weak/SoftReference, ConcurrentHashMap.newKeySet, GameProfile ---
    (True, "java/lang/ThreadLocal", "withInitial", "(Ljava/util/function/Supplier;)Ljava/lang/ThreadLocal;"),
    (False, "java/lang/ThreadLocal", "get", "()Ljava/lang/Object;"),
    (False, "java/lang/ThreadLocal", "set", "(Ljava/lang/Object;)V"),
    (False, "java/lang/ThreadLocal", "remove", "()V"),
    *[
        (False, cls, "get", "()Ljava/lang/Object;")
        for cls in ("java/lang/ref/Reference", "java/lang/ref/WeakReference", "java/lang/ref/SoftReference")
    ],
    *[
        (False, cls, "clear", "()V")
        for cls in ("java/lang/ref/Reference", "java/lang/ref/WeakReference", "java/lang/ref/SoftReference")
    ],
    (True, "java/util/concurrent/ConcurrentHashMap", "newKeySet", "()Ljava/util/concurrent/ConcurrentHashMap$KeySetView;"),
    (True, "java/util/concurrent/ConcurrentHashMap", "newKeySet", "(I)Ljava/util/concurrent/ConcurrentHashMap$KeySetView;"),
    (False, "com/mojang/authlib/GameProfile", "getId", "()Ljava/util/UUID;"),
    (False, "com/mojang/authlib/GameProfile", "getName", "()Ljava/lang/String;"),
    (False, "com/mojang/authlib/GameProfile", "isComplete", "()Z"),
    # --- Pure JDK functional combinators ---
    (True, "java/util/function/Function", "identity", "()Ljava/util/function/Function;"),
    (True, "java/util/function/UnaryOperator", "identity", "()Ljava/util/function/UnaryOperator;"),
    (True, "java/util/function/Predicate", "not", "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;"),
    (False, "java/util/function/Predicate", "negate", "()Ljava/util/function/Predicate;"),
    (False, "java/util/function/Predicate", "and", "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;"),
    (False, "java/util/function/Predicate", "or", "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;"),
    (False, "java/util/function/Function", "andThen", "(Ljava/util/function/Function;)Ljava/util/function/Function;"),
    (False, "java/util/function/Function", "compose", "(Ljava/util/function/Function;)Ljava/util/function/Function;"),
    (False, "java/util/function/Consumer", "andThen", "(Ljava/util/function/Consumer;)Ljava/util/function/Consumer;"),
    # --- Pure Util.fixedSize / createIndexLookup + DatagenModLoader.isRunningDataGen ---
    (True, "net/minecraft/Util", "fixedSize", "(Ljava/util/List;I)Lcom/mojang/serialization/DataResult;"),
    (True, "net/minecraft/Util", "fixedSize", "(Ljava/util/stream/IntStream;I)Lcom/mojang/serialization/DataResult;"),
    (True, "net/minecraft/Util", "createIndexLookup", "(Ljava/util/List;)Ljava/util/function/ToIntFunction;"),
    (True, "net/minecraft/Util", "allOf", "(Ljava/util/List;)Ljava/util/function/Predicate;"),
    (True, "net/minecraft/Util", "anyOf", "(Ljava/util/List;)Ljava/util/function/Predicate;"),
    (True, "net/neoforged/neoforge/data/loading/DatagenModLoader", "isRunningDataGen", "()Z"),
    (True, "org/slf4j/MarkerFactory", "getMarker", "(Ljava/lang/String;)Lorg/slf4j/Marker;"),
    (True, "org/slf4j/MarkerFactory", "getDetachedMarker", "(Ljava/lang/String;)Lorg/slf4j/Marker;"),
    (False, "org/slf4j/Marker", "getName", "()Ljava/lang/String;"),
    (True, "java/util/Map", "entry", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map$Entry;"),
    (True, "org/apache/commons/lang3/StringEscapeUtils", "escapeJava", "(Ljava/lang/String;)Ljava/lang/String;"),
    (True, "org/apache/commons/lang3/StringEscapeUtils", "unescapeJava", "(Ljava/lang/String;)Ljava/lang/String;"),
    (True, "io/netty/util/AttributeKey", "valueOf", "(Ljava/lang/String;)Lio/netty/util/AttributeKey;"),
    (True, "io/netty/util/AttributeKey", "newInstance", "(Ljava/lang/String;)Lio/netty/util/AttributeKey;"),
    (True, "io/netty/util/AttributeKey", "valueOf", "(Ljava/lang/Class;Ljava/lang/String;)Lio/netty/util/AttributeKey;"),
    (False, "io/netty/util/AttributeKey", "name", "()Ljava/lang/String;"),
    (False, "io/netty/util/AttributeKey", "id", "()I"),
    (False, "com/mojang/serialization/Codec", "validate", "(Ljava/util/function/Function;)Lcom/mojang/serialization/Codec;"),
    (False, "com/mojang/serialization/codecs/PrimitiveCodec", "validate", "(Ljava/util/function/Function;)Lcom/mojang/serialization/Codec;"),
    (False, "com/mojang/serialization/MapCodec", "validate", "(Ljava/util/function/Function;)Lcom/mojang/serialization/MapCodec;"),
    # --- Pure IEEE-754 org/joml/Math intrinsics ---
    (True, "org/joml/Math", "abs", "(F)F"),
    (True, "org/joml/Math", "abs", "(D)D"),
    (True, "org/joml/Math", "abs", "(I)I"),
    (True, "org/joml/Math", "min", "(FF)F"),
    (True, "org/joml/Math", "min", "(DD)D"),
    (True, "org/joml/Math", "min", "(II)I"),
    (True, "org/joml/Math", "max", "(FF)F"),
    (True, "org/joml/Math", "max", "(DD)D"),
    (True, "org/joml/Math", "max", "(II)I"),
    (True, "org/joml/Math", "clamp", "(FFF)F"),
    (True, "org/joml/Math", "clamp", "(DDD)D"),
    (True, "org/joml/Math", "clamp", "(III)I"),
    (True, "org/joml/Math", "sin", "(F)F"),
    (True, "org/joml/Math", "sin", "(D)D"),
    (True, "org/joml/Math", "cos", "(F)F"),
    (True, "org/joml/Math", "cos", "(D)D"),
    (True, "org/joml/Math", "cosFromSin", "(FF)F"),
    (True, "org/joml/Math", "cosFromSin", "(DD)D"),
    (True, "org/joml/Math", "tan", "(F)F"),
    (True, "org/joml/Math", "tan", "(D)D"),
    (True, "org/joml/Math", "asin", "(F)F"),
    (True, "org/joml/Math", "asin", "(D)D"),
    (True, "org/joml/Math", "acos", "(F)F"),
    (True, "org/joml/Math", "acos", "(D)D"),
    (True, "org/joml/Math", "safeAsin", "(F)F"),
    (True, "org/joml/Math", "safeAsin", "(D)D"),
    (True, "org/joml/Math", "safeAcos", "(F)F"),
    (True, "org/joml/Math", "safeAcos", "(D)D"),
    (True, "org/joml/Math", "atan2", "(FF)F"),
    (True, "org/joml/Math", "atan2", "(DD)D"),
    (True, "org/joml/Math", "fastAtan2", "(DD)D"),
    (True, "org/joml/Math", "sqrt", "(F)F"),
    (True, "org/joml/Math", "sqrt", "(D)D"),
    (True, "org/joml/Math", "invsqrt", "(F)F"),
    (True, "org/joml/Math", "invsqrt", "(D)D"),
    (True, "org/joml/Math", "fma", "(FFF)F"),
    (True, "org/joml/Math", "fma", "(DDD)D"),
    (True, "org/joml/Math", "lerp", "(FFF)F"),
    (True, "org/joml/Math", "lerp", "(DDD)D"),
    (True, "org/joml/Math", "floor", "(F)F"),
    (True, "org/joml/Math", "floor", "(D)D"),
    (True, "org/joml/Math", "ceil", "(F)F"),
    (True, "org/joml/Math", "ceil", "(D)D"),
    (True, "org/joml/Math", "round", "(F)I"),
    (True, "org/joml/Math", "round", "(D)J"),
    (True, "org/joml/Math", "roundHalfDown", "(F)I"),
    (True, "org/joml/Math", "roundHalfDown", "(D)I"),
    (True, "org/joml/Math", "roundHalfEven", "(F)I"),
    (True, "org/joml/Math", "roundHalfEven", "(D)I"),
    (True, "org/joml/Math", "roundHalfUp", "(F)I"),
    (True, "org/joml/Math", "roundHalfUp", "(D)I"),
    (True, "org/joml/Math", "roundUsing", "(FI)I"),
    (True, "org/joml/Math", "roundUsing", "(DI)I"),
    (True, "org/joml/Math", "toRadians", "(F)F"),
    (True, "org/joml/Math", "toRadians", "(D)D"),
    (True, "org/joml/Math", "toDegrees", "(D)D"),
    (True, "org/joml/Math", "exp", "(D)D"),
    (True, "org/joml/Math", "signum", "(F)F"),
    (True, "org/joml/Math", "signum", "(D)D"),
    (True, "org/joml/Math", "signum", "(I)I"),
    (True, "org/joml/Math", "signum", "(J)I"),
    (True, "org/joml/Math", "isFinite", "(F)Z"),
    (True, "org/joml/Math", "isFinite", "(D)Z"),
    (True, "org/joml/Math", "absEqualsOne", "(F)Z"),
    (True, "org/joml/Math", "absEqualsOne", "(D)Z"),
    (False, "org/joml/Matrix4f", "getRowColumn", "(II)F"),
    (False, "org/joml/Matrix4f", "setRowColumn", "(IIF)Lorg/joml/Matrix4f;"),
    (False, "org/joml/Matrix4f", "get", "(II)F"),
    (False, "org/joml/Matrix4f", "set", "(IIF)Lorg/joml/Matrix4f;"),
    # Pure in-memory `java/util/Properties` (NEVER IO load/store/save/loadFromXML)
    (False, "java/util/Properties", "getProperty", "(Ljava/lang/String;)Ljava/lang/String;"),
    (False, "java/util/Properties", "getProperty", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"),
    (False, "java/util/Properties", "setProperty", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/Object;"),
    (False, "java/util/Properties", "stringPropertyNames", "()Ljava/util/Set;"),
    (False, "java/math/MathContext", "getPrecision", "()I"),
    (False, "java/math/MathContext", "getRoundingMode", "()Ljava/math/RoundingMode;"),
    # --- Pure java/time/Duration & java/util/concurrent/TimeUnit ---
    (True, "java/time/Duration", "ofNanos", "(J)Ljava/time/Duration;"),
    (True, "java/time/Duration", "ofMillis", "(J)Ljava/time/Duration;"),
    (True, "java/time/Duration", "ofSeconds", "(J)Ljava/time/Duration;"),
    (True, "java/time/Duration", "ofSeconds", "(JJ)Ljava/time/Duration;"),
    (True, "java/time/Duration", "ofMinutes", "(J)Ljava/time/Duration;"),
    (True, "java/time/Duration", "ofHours", "(J)Ljava/time/Duration;"),
    (True, "java/time/Duration", "ofDays", "(J)Ljava/time/Duration;"),
    (False, "java/time/Duration", "toNanos", "()J"),
    (False, "java/time/Duration", "toMillis", "()J"),
    (False, "java/time/Duration", "toSeconds", "()J"),
    (False, "java/time/Duration", "getSeconds", "()J"),
    (False, "java/time/Duration", "toMinutes", "()J"),
    (False, "java/time/Duration", "toHours", "()J"),
    (False, "java/time/Duration", "toDays", "()J"),
    (False, "java/time/Duration", "getNano", "()I"),
    (False, "java/time/Duration", "isZero", "()Z"),
    (False, "java/time/Duration", "isNegative", "()Z"),
    (False, "java/time/Duration", "toString", "()Ljava/lang/String;"),
    *[
        (False, "java/util/concurrent/TimeUnit", m, "(J)J")
        for m in ("toNanos", "toMicros", "toMillis", "toSeconds", "toMinutes", "toHours", "toDays")
    ],
    (False, "java/util/concurrent/TimeUnit", "convert", "(JLjava/util/concurrent/TimeUnit;)J"),
    # --- Pure in-memory Netty ByteBuf / Unpooled (backed by ExtPureOp) ---
    (True, "io/netty/buffer/Unpooled", "buffer", "(I)Lio/netty/buffer/ByteBuf;"),
    (True, "io/netty/buffer/Unpooled", "wrappedBuffer", "([B)Lio/netty/buffer/ByteBuf;"),
    (False, "io/netty/buffer/ByteBuf", "readableBytes", "()I"),
    (False, "io/netty/buffer/ByteBuf", "capacity", "()I"),
    (False, "io/netty/buffer/ByteBuf", "readerIndex", "()I"),
    (False, "io/netty/buffer/ByteBuf", "readerIndex", "(I)Lio/netty/buffer/ByteBuf;"),
    (False, "io/netty/buffer/ByteBuf", "writerIndex", "()I"),
    (False, "io/netty/buffer/ByteBuf", "writerIndex", "(I)Lio/netty/buffer/ByteBuf;"),
    (False, "io/netty/buffer/ByteBuf", "array", "()[B"),
    (False, "io/netty/buffer/ByteBuf", "readByte", "()B"),
    (False, "io/netty/buffer/ByteBuf", "readShort", "()S"),
    (False, "io/netty/buffer/ByteBuf", "readInt", "()I"),
    (False, "io/netty/buffer/ByteBuf", "readLong", "()J"),
    (False, "io/netty/buffer/ByteBuf", "readFloat", "()F"),
    (False, "io/netty/buffer/ByteBuf", "readDouble", "()D"),
    (False, "io/netty/buffer/ByteBuf", "readBytes", "([B)Lio/netty/buffer/ByteBuf;"),
    (False, "io/netty/buffer/ByteBuf", "writeByte", "(I)Lio/netty/buffer/ByteBuf;"),
    (False, "io/netty/buffer/ByteBuf", "writeShort", "(I)Lio/netty/buffer/ByteBuf;"),
    (False, "io/netty/buffer/ByteBuf", "writeInt", "(I)Lio/netty/buffer/ByteBuf;"),
    (False, "io/netty/buffer/ByteBuf", "writeLong", "(J)Lio/netty/buffer/ByteBuf;"),
    (False, "io/netty/buffer/ByteBuf", "writeFloat", "(F)Lio/netty/buffer/ByteBuf;"),
    (False, "io/netty/buffer/ByteBuf", "writeDouble", "(D)Lio/netty/buffer/ByteBuf;"),
    (False, "io/netty/buffer/ByteBuf", "writeBytes", "([B)Lio/netty/buffer/ByteBuf;"),
    (False, "io/netty/buffer/ByteBuf", "writeBytes", "([BII)Lio/netty/buffer/ByteBuf;"),
    # --- Pure SequencedCollection / Queue / Deque owners ---
    *[
        (False, cls, m, d)
        for cls in (
            "java/util/SequencedCollection",
            "java/util/PriorityQueue",
            "java/util/concurrent/ConcurrentLinkedQueue",
            "java/util/concurrent/ConcurrentLinkedDeque",
        )
        for (m, d) in (
            ("getFirst", "()Ljava/lang/Object;"),
            ("getLast", "()Ljava/lang/Object;"),
            ("removeFirst", "()Ljava/lang/Object;"),
            ("removeLast", "()Ljava/lang/Object;"),
            ("addFirst", "(Ljava/lang/Object;)V"),
            ("addLast", "(Ljava/lang/Object;)V"),
            ("peek", "()Ljava/lang/Object;"),
            ("peekFirst", "()Ljava/lang/Object;"),
            ("peekLast", "()Ljava/lang/Object;"),
            ("element", "()Ljava/lang/Object;"),
            ("poll", "()Ljava/lang/Object;"),
            ("pollFirst", "()Ljava/lang/Object;"),
            ("pollLast", "()Ljava/lang/Object;"),
            ("pop", "()Ljava/lang/Object;"),
            ("remove", "()Ljava/lang/Object;"),
            ("push", "(Ljava/lang/Object;)V"),
            ("offer", "(Ljava/lang/Object;)Z"),
            ("offerFirst", "(Ljava/lang/Object;)Z"),
            ("offerLast", "(Ljava/lang/Object;)Z"),
            ("reversed", "()Ljava/util/List;"),
            ("reversed", "()Ljava/util/SequencedCollection;"),
            ("reversed", "()Ljava/util/Deque;"),
        )
    ],
    # --- java/util/Map.ofEntries ---
    (True, "java/util/Map", "ofEntries", "([Ljava/util/Map$Entry;)Ljava/util/Map;"),
    # --- Bounded non-reflective java/lang/StackWalker ---
    (True, "java/lang/StackWalker", "getInstance", "()Ljava/lang/StackWalker;"),
    (True, "java/lang/StackWalker", "getInstance", "(Ljava/lang/StackWalker$Option;)Ljava/lang/StackWalker;"),
    (True, "java/lang/StackWalker", "getInstance", "(Ljava/util/Set;)Ljava/lang/StackWalker;"),
    (False, "java/lang/StackWalker", "getCallerClass", "()Ljava/lang/Class;"),
    # --- Bounded static JAR-manifest java/util/ServiceLoader (load checked separately!) ---
    (False, "java/util/ServiceLoader", "findFirst", "()Ljava/util/Optional;"),
    (False, "java/util/ServiceLoader", "iterator", "()Ljava/util/Iterator;"),
    (False, "java/util/ServiceLoader", "stream", "()Ljava/util/stream/Stream;"),
    (False, "java/util/ServiceLoader$Provider", "get", "()Ljava/lang/Object;"),
    (False, "java/util/ServiceLoader$Provider", "type", "()Ljava/lang/Class;"),
    # --- Bounded hook-local Guava CacheBuilder / Cache / LoadingCache / CacheLoader ---
    (True, "com/google/common/cache/CacheBuilder", "newBuilder", "()Lcom/google/common/cache/CacheBuilder;"),
    (True, "com/google/common/cache/CacheLoader", "from", "(Lcom/google/common/base/Function;)Lcom/google/common/cache/CacheLoader;"),
    (True, "com/google/common/cache/CacheLoader", "from", "(Ljava/util/function/Function;)Lcom/google/common/cache/CacheLoader;"),
    *[
        (False, "com/google/common/cache/CacheBuilder", m, "()Lcom/google/common/cache/CacheBuilder;")
        for m in ("weakKeys", "weakValues", "softValues", "recordStats")
    ],
    (False, "com/google/common/cache/CacheBuilder", "initialCapacity", "(I)Lcom/google/common/cache/CacheBuilder;"),
    (False, "com/google/common/cache/CacheBuilder", "concurrencyLevel", "(I)Lcom/google/common/cache/CacheBuilder;"),
    (False, "com/google/common/cache/CacheBuilder", "maximumSize", "(J)Lcom/google/common/cache/CacheBuilder;"),
    (False, "com/google/common/cache/CacheBuilder", "maximumWeight", "(J)Lcom/google/common/cache/CacheBuilder;"),
    *[
        (False, "com/google/common/cache/CacheBuilder", m, "(Ljava/time/Duration;)Lcom/google/common/cache/CacheBuilder;")
        for m in ("expireAfterWrite", "expireAfterAccess", "refreshAfterWrite")
    ],
    *[
        (False, "com/google/common/cache/CacheBuilder", m, "(JLjava/util/concurrent/TimeUnit;)Lcom/google/common/cache/CacheBuilder;")
        for m in ("expireAfterWrite", "expireAfterAccess", "refreshAfterWrite")
    ],
    (False, "com/google/common/cache/CacheBuilder", "build", "()Lcom/google/common/cache/Cache;"),
    (False, "com/google/common/cache/CacheBuilder", "build", "(Lcom/google/common/cache/CacheLoader;)Lcom/google/common/cache/LoadingCache;"),
    *[
        (False, cls, m, d)
        for cls in ("com/google/common/cache/Cache", "com/google/common/cache/LoadingCache")
        for (m, d) in (
            ("getIfPresent", "(Ljava/lang/Object;)Ljava/lang/Object;"),
            ("get", "(Ljava/lang/Object;Ljava/util/concurrent/Callable;)Ljava/lang/Object;"),
            ("put", "(Ljava/lang/Object;Ljava/lang/Object;)V"),
            ("putAll", "(Ljava/util/Map;)V"),
            ("invalidate", "(Ljava/lang/Object;)V"),
            ("invalidateAll", "()V"),
            ("invalidateAll", "(Ljava/lang/Iterable;)V"),
            ("size", "()J"),
            ("asMap", "()Ljava/util/concurrent/ConcurrentMap;"),
            ("cleanUp", "()V"),
        )
    ],
    (False, "com/google/common/cache/LoadingCache", "get", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    (False, "com/google/common/cache/LoadingCache", "getUnchecked", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    (False, "com/google/common/cache/LoadingCache", "apply", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    # --- Slice 4A RuntimeStdOp intrinsics (1:1 mirror of bytecode_subset_vm.rs) ---
    # 1. Bounded Gson / GsonBuilder
    (False, "com/google/gson/GsonBuilder", "setPrettyPrinting", "()Lcom/google/gson/GsonBuilder;"),
    (False, "com/google/gson/GsonBuilder", "disableHtmlEscaping", "()Lcom/google/gson/GsonBuilder;"),
    (False, "com/google/gson/GsonBuilder", "serializeNulls", "()Lcom/google/gson/GsonBuilder;"),
    (False, "com/google/gson/GsonBuilder", "setLenient", "()Lcom/google/gson/GsonBuilder;"),
    (False, "com/google/gson/GsonBuilder", "enableComplexMapKeySerialization", "()Lcom/google/gson/GsonBuilder;"),
    (False, "com/google/gson/GsonBuilder", "excludeFieldsWithoutExposeAnnotation", "()Lcom/google/gson/GsonBuilder;"),
    (False, "com/google/gson/GsonBuilder", "registerTypeAdapter", "(Ljava/lang/reflect/Type;Ljava/lang/Object;)Lcom/google/gson/GsonBuilder;"),
    (False, "com/google/gson/GsonBuilder", "registerTypeHierarchyAdapter", "(Ljava/lang/Class;Ljava/lang/Object;)Lcom/google/gson/GsonBuilder;"),
    (False, "com/google/gson/GsonBuilder", "registerTypeAdapterFactory", "(Lcom/google/gson/TypeAdapterFactory;)Lcom/google/gson/GsonBuilder;"),
    (False, "com/google/gson/GsonBuilder", "setFieldNamingPolicy", "(Lcom/google/gson/FieldNamingPolicy;)Lcom/google/gson/GsonBuilder;"),
    (False, "com/google/gson/GsonBuilder", "setDateFormat", "(Ljava/lang/String;)Lcom/google/gson/GsonBuilder;"),
    (False, "com/google/gson/GsonBuilder", "create", "()Lcom/google/gson/Gson;"),
    (False, "com/google/gson/Gson", "toJson", "(Lcom/google/gson/JsonElement;)Ljava/lang/String;"),
    (False, "com/google/gson/Gson", "toJson", "(Ljava/lang/Object;)Ljava/lang/String;"),
    (False, "com/google/gson/Gson", "toJson", "(Ljava/lang/Object;Ljava/lang/Appendable;)V"),
    (False, "com/google/gson/Gson", "toJson", "(Lcom/google/gson/JsonElement;Ljava/lang/Appendable;)V"),
    (False, "com/google/gson/Gson", "toJsonTree", "(Ljava/lang/Object;)Lcom/google/gson/JsonElement;"),
    (False, "com/google/gson/Gson", "fromJson", "(Ljava/lang/String;Ljava/lang/Class;)Ljava/lang/Object;"),
    (False, "com/google/gson/Gson", "fromJson", "(Lcom/google/gson/JsonElement;Ljava/lang/Class;)Ljava/lang/Object;"),
    (False, "com/google/gson/Gson", "fromJson", "(Ljava/io/Reader;Ljava/lang/Class;)Ljava/lang/Object;"),
    (False, "com/google/gson/Gson", "fromJson", "(Ljava/lang/String;Ljava/lang/reflect/Type;)Ljava/lang/Object;"),
    (False, "com/google/gson/Gson", "fromJson", "(Lcom/google/gson/JsonElement;Ljava/lang/reflect/Type;)Ljava/lang/Object;"),
    (False, "com/google/gson/Gson", "fromJson", "(Ljava/io/Reader;Ljava/lang/reflect/Type;)Ljava/lang/Object;"),
    # 2. Synchronous CompletableFuture / CompletionStage / Future
    (True, "java/util/concurrent/CompletableFuture", "completedFuture", "(Ljava/lang/Object;)Ljava/util/concurrent/CompletableFuture;"),
    (True, "java/util/concurrent/CompletableFuture", "completedStage", "(Ljava/lang/Object;)Ljava/util/concurrent/CompletionStage;"),
    (True, "java/util/concurrent/CompletableFuture", "failedFuture", "(Ljava/lang/Throwable;)Ljava/util/concurrent/CompletableFuture;"),
    (True, "java/util/concurrent/CompletableFuture", "failedStage", "(Ljava/lang/Throwable;)Ljava/util/concurrent/CompletionStage;"),
    (True, "java/util/concurrent/CompletableFuture", "allOf", "([Ljava/util/concurrent/CompletableFuture;)Ljava/util/concurrent/CompletableFuture;"),
    (True, "java/util/concurrent/CompletableFuture", "anyOf", "([Ljava/util/concurrent/CompletableFuture;)Ljava/util/concurrent/CompletableFuture;"),
    *[
        (False, cls, m, d)
        for cls in (
            "java/util/concurrent/CompletableFuture",
            "java/util/concurrent/CompletionStage",
            "java/util/concurrent/Future",
        )
        for (m, d) in (
            ("get", "()Ljava/lang/Object;"),
            ("get", "(JLjava/util/concurrent/TimeUnit;)Ljava/lang/Object;"),
            ("join", "()Ljava/lang/Object;"),
            ("getNow", "(Ljava/lang/Object;)Ljava/lang/Object;"),
            ("isDone", "()Z"),
            ("isCancelled", "()Z"),
            ("isCompletedExceptionally", "()Z"),
            ("complete", "(Ljava/lang/Object;)Z"),
            ("completeExceptionally", "(Ljava/lang/Throwable;)Z"),
            ("cancel", "(Z)Z"),
            ("thenApply", "(Ljava/util/function/Function;)Ljava/util/concurrent/CompletableFuture;"),
            ("thenApply", "(Ljava/util/function/Function;)Ljava/util/concurrent/CompletionStage;"),
            ("thenAccept", "(Ljava/util/function/Consumer;)Ljava/util/concurrent/CompletableFuture;"),
            ("thenAccept", "(Ljava/util/function/Consumer;)Ljava/util/concurrent/CompletionStage;"),
            ("thenRun", "(Ljava/lang/Runnable;)Ljava/util/concurrent/CompletableFuture;"),
            ("thenRun", "(Ljava/lang/Runnable;)Ljava/util/concurrent/CompletionStage;"),
            ("thenCompose", "(Ljava/util/function/Function;)Ljava/util/concurrent/CompletableFuture;"),
            ("thenCompose", "(Ljava/util/function/Function;)Ljava/util/concurrent/CompletionStage;"),
            ("thenCombine", "(Ljava/util/concurrent/CompletionStage;Ljava/util/function/BiFunction;)Ljava/util/concurrent/CompletableFuture;"),
            ("thenCombine", "(Ljava/util/concurrent/CompletionStage;Ljava/util/function/BiFunction;)Ljava/util/concurrent/CompletionStage;"),
            ("exceptionally", "(Ljava/util/function/Function;)Ljava/util/concurrent/CompletableFuture;"),
            ("exceptionally", "(Ljava/util/function/Function;)Ljava/util/concurrent/CompletionStage;"),
            ("handle", "(Ljava/util/function/BiFunction;)Ljava/util/concurrent/CompletableFuture;"),
            ("handle", "(Ljava/util/function/BiFunction;)Ljava/util/concurrent/CompletionStage;"),
            ("whenComplete", "(Ljava/util/function/BiConsumer;)Ljava/util/concurrent/CompletableFuture;"),
            ("whenComplete", "(Ljava/util/function/BiConsumer;)Ljava/util/concurrent/CompletionStage;"),
            ("toCompletableFuture", "()Ljava/util/concurrent/CompletableFuture;"),
        )
    ],
    # 3. Collectors extended + LongStream / DoubleStream
    (True, "java/util/stream/Collectors", "toMap", "(Ljava/util/function/Function;Ljava/util/function/Function;Ljava/util/function/BinaryOperator;Ljava/util/function/Supplier;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "groupingBy", "(Ljava/util/function/Function;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "groupingBy", "(Ljava/util/function/Function;Ljava/util/stream/Collector;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "groupingBy", "(Ljava/util/function/Function;Ljava/util/function/Supplier;Ljava/util/stream/Collector;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "mapping", "(Ljava/util/function/Function;Ljava/util/stream/Collector;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "partitioningBy", "(Ljava/util/function/Predicate;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "partitioningBy", "(Ljava/util/function/Predicate;Ljava/util/stream/Collector;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "toCollection", "(Ljava/util/function/Supplier;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "toUnmodifiableMap", "(Ljava/util/function/Function;Ljava/util/function/Function;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collectors", "toUnmodifiableMap", "(Ljava/util/function/Function;Ljava/util/function/Function;Ljava/util/function/BinaryOperator;)Ljava/util/stream/Collector;"),
    (False, "java/util/stream/Stream", "mapToLong", "(Ljava/util/function/ToLongFunction;)Ljava/util/stream/LongStream;"),
    (False, "java/util/stream/Stream", "mapToDouble", "(Ljava/util/function/ToDoubleFunction;)Ljava/util/stream/DoubleStream;"),
    (True, "java/util/Arrays", "stream", "([J)Ljava/util/stream/LongStream;"),
    (True, "java/util/Arrays", "stream", "([D)Ljava/util/stream/DoubleStream;"),
    (True, "java/util/stream/LongStream", "empty", "()Ljava/util/stream/LongStream;"),
    (True, "java/util/stream/LongStream", "of", "(J)Ljava/util/stream/LongStream;"),
    (True, "java/util/stream/LongStream", "of", "([J)Ljava/util/stream/LongStream;"),
    (True, "java/util/stream/LongStream", "range", "(JJ)Ljava/util/stream/LongStream;"),
    (True, "java/util/stream/LongStream", "rangeClosed", "(JJ)Ljava/util/stream/LongStream;"),
    (False, "java/util/stream/LongStream", "map", "(Ljava/util/function/LongUnaryOperator;)Ljava/util/stream/LongStream;"),
    (False, "java/util/stream/LongStream", "filter", "(Ljava/util/function/LongPredicate;)Ljava/util/stream/LongStream;"),
    (False, "java/util/stream/LongStream", "boxed", "()Ljava/util/stream/Stream;"),
    (False, "java/util/stream/LongStream", "mapToObj", "(Ljava/util/function/LongFunction;)Ljava/util/stream/Stream;"),
    (False, "java/util/stream/LongStream", "sum", "()J"),
    (False, "java/util/stream/LongStream", "count", "()J"),
    (False, "java/util/stream/LongStream", "toArray", "()[J"),
    (False, "java/util/stream/LongStream", "anyMatch", "(Ljava/util/function/LongPredicate;)Z"),
    (False, "java/util/stream/LongStream", "allMatch", "(Ljava/util/function/LongPredicate;)Z"),
    (False, "java/util/stream/LongStream", "noneMatch", "(Ljava/util/function/LongPredicate;)Z"),
    (False, "java/util/stream/LongStream", "forEach", "(Ljava/util/function/LongConsumer;)V"),
    (False, "java/util/stream/LongStream", "forEachOrdered", "(Ljava/util/function/LongConsumer;)V"),
    (True, "java/util/stream/DoubleStream", "empty", "()Ljava/util/stream/DoubleStream;"),
    (True, "java/util/stream/DoubleStream", "of", "(D)Ljava/util/stream/DoubleStream;"),
    (True, "java/util/stream/DoubleStream", "of", "([D)Ljava/util/stream/DoubleStream;"),
    (False, "java/util/stream/DoubleStream", "map", "(Ljava/util/function/DoubleUnaryOperator;)Ljava/util/stream/DoubleStream;"),
    (False, "java/util/stream/DoubleStream", "filter", "(Ljava/util/function/DoublePredicate;)Ljava/util/stream/DoubleStream;"),
    (False, "java/util/stream/DoubleStream", "boxed", "()Ljava/util/stream/Stream;"),
    (False, "java/util/stream/DoubleStream", "mapToObj", "(Ljava/util/function/DoubleFunction;)Ljava/util/stream/Stream;"),
    (False, "java/util/stream/DoubleStream", "sum", "()D"),
    (False, "java/util/stream/DoubleStream", "count", "()J"),
    (False, "java/util/stream/DoubleStream", "toArray", "()[D"),
    (False, "java/util/stream/DoubleStream", "anyMatch", "(Ljava/util/function/DoublePredicate;)Z"),
    (False, "java/util/stream/DoubleStream", "allMatch", "(Ljava/util/function/DoublePredicate;)Z"),
    (False, "java/util/stream/DoubleStream", "noneMatch", "(Ljava/util/function/DoublePredicate;)Z"),
    (False, "java/util/stream/DoubleStream", "forEach", "(Ljava/util/function/DoubleConsumer;)V"),
    (False, "java/util/stream/DoubleStream", "forEachOrdered", "(Ljava/util/function/DoubleConsumer;)V"),
    # 4. Guava HashBiMap / BiMap / ImmutableBiMap
    (True, "com/google/common/collect/HashBiMap", "create", "()Lcom/google/common/collect/HashBiMap;"),
    (True, "com/google/common/collect/HashBiMap", "create", "(I)Lcom/google/common/collect/HashBiMap;"),
    (True, "com/google/common/collect/HashBiMap", "create", "(Ljava/util/Map;)Lcom/google/common/collect/HashBiMap;"),
    (True, "com/google/common/collect/ImmutableBiMap", "of", "()Lcom/google/common/collect/ImmutableBiMap;"),
    (True, "com/google/common/collect/ImmutableBiMap", "copyOf", "(Ljava/util/Map;)Lcom/google/common/collect/ImmutableBiMap;"),
    *[
        (False, cls, m, d)
        for cls in (
            "com/google/common/collect/BiMap",
            "com/google/common/collect/HashBiMap",
            "com/google/common/collect/ImmutableBiMap",
        )
        for (m, d) in (
            ("inverse", "()Lcom/google/common/collect/BiMap;"),
            ("inverse", "()Lcom/google/common/collect/ImmutableBiMap;"),
            ("forcePut", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
            ("values", "()Ljava/util/Set;"),
            ("values", "()Lcom/google/common/collect/ImmutableSet;"),
        )
    ],
    # 5. Kotlin ClassToken Reflection & JvmClassMappingKt & KClass
    (True, "kotlin/jvm/internal/Reflection", "getOrCreateKotlinClass", "(Ljava/lang/Class;)Lkotlin/reflect/KClass;"),
    (True, "kotlin/jvm/internal/Reflection", "getOrCreateKotlinPackage", "(Ljava/lang/Class;)Lkotlin/reflect/KDeclarationContainer;"),
    (True, "kotlin/jvm/internal/Reflection", "getOrCreateKotlinPackage", "(Ljava/lang/Class;Ljava/lang/String;)Lkotlin/reflect/KDeclarationContainer;"),
    (True, "kotlin/jvm/JvmClassMappingKt", "getJavaClass", "(Lkotlin/reflect/KClass;)Ljava/lang/Class;"),
    (True, "kotlin/jvm/JvmClassMappingKt", "getJavaObjectType", "(Lkotlin/reflect/KClass;)Ljava/lang/Class;"),
    (True, "kotlin/jvm/JvmClassMappingKt", "getJavaPrimitiveType", "(Lkotlin/reflect/KClass;)Ljava/lang/Class;"),
    (True, "kotlin/jvm/JvmClassMappingKt", "getKotlinClass", "(Ljava/lang/Class;)Lkotlin/reflect/KClass;"),
    (False, "kotlin/reflect/KClass", "getSimpleName", "()Ljava/lang/String;"),
    (False, "kotlin/reflect/KClass", "getQualifiedName", "()Ljava/lang/String;"),
    (False, "kotlin/reflect/KClass", "isInstance", "(Ljava/lang/Object;)Z"),
    (False, "kotlin/reflect/KClass", "equals", "(Ljava/lang/Object;)Z"),
    (False, "kotlin/reflect/KClass", "hashCode", "()I"),
    (False, "kotlin/reflect/KClass", "toString", "()Ljava/lang/String;"),
    # 6. Pure net/minecraft/Util leaves
    (True, "net/minecraft/Util", "pauseInIde", "(Ljava/lang/Throwable;)Ljava/lang/Throwable;"),
    (True, "net/minecraft/Util", "logAndPauseIfInIde", "(Ljava/lang/String;)V"),
    (True, "net/minecraft/Util", "logAndPauseIfInIde", "(Ljava/lang/String;Ljava/lang/Throwable;)V"),
    (True, "net/minecraft/Util", "memoize", "(Ljava/util/function/Function;)Ljava/util/function/Function;"),
    (True, "net/minecraft/Util", "memoize", "(Ljava/util/function/BiFunction;)Ljava/util/function/BiFunction;"),
    (True, "net/minecraft/Util", "getOrElse", "(Ljava/util/Optional;Ljava/lang/Object;)Ljava/lang/Object;"),
    (True, "net/minecraft/Util", "copyAndPut", "(Ljava/util/Map;Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map;"),
    (True, "net/minecraft/Util", "mapValues", "(Ljava/util/Map;Ljava/util/function/Function;)Ljava/util/Map;"),
    (True, "net/minecraft/Util", "prefix", "(Ljava/lang/String;Ljava/util/function/Consumer;)Ljava/util/function/Consumer;"),
    # 7. Read-only Thread.currentThread() + Single-thread ReentrantLock / ReadWriteLock
    (True, "java/lang/Thread", "currentThread", "()Ljava/lang/Thread;"),
    (False, "java/lang/Thread", "getName", "()Ljava/lang/String;"),
    (False, "java/lang/Thread", "getId", "()J"),
    (False, "java/lang/Thread", "threadId", "()J"),
    (False, "java/lang/Thread", "isAlive", "()Z"),
    (False, "java/lang/Thread", "isInterrupted", "()Z"),
    (False, "java/lang/Thread", "isDaemon", "()Z"),
    (False, "java/lang/Thread", "getPriority", "()I"),
    (False, "java/lang/Thread", "getStackTrace", "()[Ljava/lang/StackTraceElement;"),
    *[
        (False, cls, m, d)
        for cls in (
            "java/util/concurrent/locks/Lock",
            "java/util/concurrent/locks/ReentrantLock",
            "java/util/concurrent/locks/ReentrantReadWriteLock$ReadLock",
            "java/util/concurrent/locks/ReentrantReadWriteLock$WriteLock",
        )
        for (m, d) in (
            ("lock", "()V"),
            ("lockInterruptibly", "()V"),
            ("tryLock", "()Z"),
            ("tryLock", "(JLjava/util/concurrent/TimeUnit;)Z"),
            ("unlock", "()V"),
            ("isHeldByCurrentThread", "()Z"),
            ("isLocked", "()Z"),
            ("getHoldCount", "()I"),
        )
    ],
    (False, "java/util/concurrent/locks/ReadWriteLock", "readLock", "()Ljava/util/concurrent/locks/Lock;"),
    (False, "java/util/concurrent/locks/ReadWriteLock", "writeLock", "()Ljava/util/concurrent/locks/Lock;"),
    (False, "java/util/concurrent/locks/ReentrantReadWriteLock", "readLock", "()Ljava/util/concurrent/locks/ReentrantReadWriteLock$ReadLock;"),
    (False, "java/util/concurrent/locks/ReentrantReadWriteLock", "writeLock", "()Ljava/util/concurrent/locks/ReentrantReadWriteLock$WriteLock;"),
    (False, "java/util/concurrent/locks/ReentrantReadWriteLock", "readLock", "()Ljava/util/concurrent/locks/Lock;"),
    (False, "java/util/concurrent/locks/ReentrantReadWriteLock", "writeLock", "()Ljava/util/concurrent/locks/Lock;"),
    # Step B: Deterministic single-thread StampedLock + Collector.of (4/5-arg custom pure collector)
    (False, "java/util/concurrent/locks/StampedLock", "tryOptimisticRead", "()J"),
    (False, "java/util/concurrent/locks/StampedLock", "validate", "(J)Z"),
    (False, "java/util/concurrent/locks/StampedLock", "readLock", "()J"),
    (False, "java/util/concurrent/locks/StampedLock", "readLockInterruptibly", "()J"),
    (False, "java/util/concurrent/locks/StampedLock", "tryReadLock", "()J"),
    (False, "java/util/concurrent/locks/StampedLock", "writeLock", "()J"),
    (False, "java/util/concurrent/locks/StampedLock", "writeLockInterruptibly", "()J"),
    (False, "java/util/concurrent/locks/StampedLock", "tryWriteLock", "()J"),
    (False, "java/util/concurrent/locks/StampedLock", "unlockRead", "(J)V"),
    (False, "java/util/concurrent/locks/StampedLock", "unlockWrite", "(J)V"),
    (False, "java/util/concurrent/locks/StampedLock", "unlock", "(J)V"),
    (False, "java/util/concurrent/locks/StampedLock", "tryUnlockRead", "()Z"),
    (False, "java/util/concurrent/locks/StampedLock", "tryUnlockWrite", "()Z"),
    (False, "java/util/concurrent/locks/StampedLock", "isReadLocked", "()Z"),
    (False, "java/util/concurrent/locks/StampedLock", "isWriteLocked", "()Z"),
    (False, "java/util/concurrent/locks/StampedLock", "tryConvertToWriteLock", "(J)J"),
    (False, "java/util/concurrent/locks/StampedLock", "tryConvertToReadLock", "(J)J"),
    (False, "java/util/concurrent/locks/StampedLock", "tryConvertToOptimisticRead", "(J)J"),
    (False, "java/util/concurrent/locks/StampedLock", "asReadLock", "()Ljava/util/concurrent/locks/Lock;"),
    (False, "java/util/concurrent/locks/StampedLock", "asWriteLock", "()Ljava/util/concurrent/locks/Lock;"),
    (False, "java/util/concurrent/locks/StampedLock", "asReadWriteLock", "()Ljava/util/concurrent/locks/ReadWriteLock;"),
    (True, "java/util/stream/Collector", "of", "(Ljava/util/function/Supplier;Ljava/util/function/BiConsumer;Ljava/util/function/BinaryOperator;[Ljava/util/stream/Collector$Characteristics;)Ljava/util/stream/Collector;"),
    (True, "java/util/stream/Collector", "of", "(Ljava/util/function/Supplier;Ljava/util/function/BiConsumer;Ljava/util/function/BinaryOperator;Ljava/util/function/Function;[Ljava/util/stream/Collector$Characteristics;)Ljava/util/stream/Collector;"),
    # 8. StackTraceElement + Log4j MessageFactory / Message + Object.clone
    (False, "java/lang/StackTraceElement", "getClassName", "()Ljava/lang/String;"),
    (False, "java/lang/StackTraceElement", "getMethodName", "()Ljava/lang/String;"),
    (False, "java/lang/StackTraceElement", "getFileName", "()Ljava/lang/String;"),
    (False, "java/lang/StackTraceElement", "getLineNumber", "()I"),
    (False, "java/lang/StackTraceElement", "isNativeMethod", "()Z"),
    (False, "java/lang/StackTraceElement", "toString", "()Ljava/lang/String;"),
    (False, "org/apache/logging/log4j/Logger", "getMessageFactory", "()Lorg/apache/logging/log4j/message/MessageFactory;"),
    (False, "org/apache/logging/log4j/message/MessageFactory", "newMessage", "(Ljava/lang/String;[Ljava/lang/Object;)Lorg/apache/logging/log4j/message/Message;"),
    (False, "org/apache/logging/log4j/message/MessageFactory", "newMessage", "(Ljava/lang/String;)Lorg/apache/logging/log4j/message/Message;"),
    (False, "org/apache/logging/log4j/message/MessageFactory", "newMessage", "(Ljava/lang/Object;)Lorg/apache/logging/log4j/message/Message;"),
    (False, "org/apache/logging/log4j/message/Message", "getFormattedMessage", "()Ljava/lang/String;"),
    (False, "org/apache/logging/log4j/message/Message", "getFormat", "()Ljava/lang/String;"),
    (False, "org/apache/logging/log4j/message/Message", "getParameters", "()[Ljava/lang/Object;"),
    (False, "java/lang/Object", "clone", "()Ljava/lang/Object;"),
    # 9. Pure ARGB java/awt/Color value object
    (False, "java/awt/Color", "getRGB", "()I"),
    (False, "java/awt/Color", "getRed", "()I"),
    (False, "java/awt/Color", "getGreen", "()I"),
    (False, "java/awt/Color", "getBlue", "()I"),
    (False, "java/awt/Color", "getAlpha", "()I"),
    (False, "java/awt/Color", "brighter", "()Ljava/awt/Color;"),
    (False, "java/awt/Color", "darker", "()Ljava/awt/Color;"),
    (False, "java/awt/Color", "equals", "(Ljava/lang/Object;)Z"),
    (False, "java/awt/Color", "hashCode", "()I"),
    (False, "java/awt/Color", "toString", "()Ljava/lang/String;"),
    (True, "java/awt/Color", "HSBtoRGB", "(FFF)I"),
    (True, "java/awt/Color", "getHSBColor", "(FFF)Ljava/awt/Color;"),
    (True, "java/awt/Color", "RGBtoHSB", "(III[F)[F"),
    (True, "java/awt/Color", "decode", "(Ljava/lang/String;)Ljava/awt/Color;"),
    # 10. Pure formatting: NumberFormat / DecimalFormat / SimpleDateFormat / Date
    (True, "java/text/NumberFormat", "getInstance", "()Ljava/text/NumberFormat;"),
    (True, "java/text/NumberFormat", "getInstance", "(Ljava/util/Locale;)Ljava/text/NumberFormat;"),
    (True, "java/text/NumberFormat", "getNumberInstance", "()Ljava/text/NumberFormat;"),
    (True, "java/text/NumberFormat", "getNumberInstance", "(Ljava/util/Locale;)Ljava/text/NumberFormat;"),
    (True, "java/text/NumberFormat", "getIntegerInstance", "()Ljava/text/NumberFormat;"),
    (True, "java/text/NumberFormat", "getIntegerInstance", "(Ljava/util/Locale;)Ljava/text/NumberFormat;"),
    (True, "java/text/NumberFormat", "getPercentInstance", "()Ljava/text/NumberFormat;"),
    (True, "java/text/NumberFormat", "getPercentInstance", "(Ljava/util/Locale;)Ljava/text/NumberFormat;"),
    *[
        (False, cls, m, d)
        for cls in ("java/text/NumberFormat", "java/text/DecimalFormat")
        for (m, d) in (
            ("format", "(D)Ljava/lang/String;"),
            ("format", "(J)Ljava/lang/String;"),
            ("format", "(Ljava/lang/Object;)Ljava/lang/String;"),
            ("setMaximumFractionDigits", "(I)V"),
            ("setMinimumFractionDigits", "(I)V"),
            ("setMaximumIntegerDigits", "(I)V"),
            ("setMinimumIntegerDigits", "(I)V"),
            ("setGroupingUsed", "(Z)V"),
            ("isGroupingUsed", "()Z"),
            ("setRoundingMode", "(Ljava/math/RoundingMode;)V"),
            ("applyPattern", "(Ljava/lang/String;)V"),
        )
    ],
    *[
        (False, cls, "format", "(Ljava/util/Date;)Ljava/lang/String;")
        for cls in ("java/text/DateFormat", "java/text/SimpleDateFormat")
    ],
    (False, "java/util/Date", "getTime", "()J"),
    (False, "java/util/Date", "setTime", "(J)V"),
    (False, "java/util/Date", "before", "(Ljava/util/Date;)Z"),
    (False, "java/util/Date", "after", "(Ljava/util/Date;)Z"),
    (False, "java/util/Date", "compareTo", "(Ljava/util/Date;)I"),
    (False, "java/util/Date", "equals", "(Ljava/lang/Object;)Z"),
    (False, "java/util/Date", "hashCode", "()I"),
    (False, "java/util/Date", "toString", "()Ljava/lang/String;"),
    # 11. Pure Enum.getDeclaringClass, ListIterator, JsonParser, Unpooled.buffer, ServiceLoader.stream/Provider, Dist
    (False, "java/lang/Enum", "getDeclaringClass", "()Ljava/lang/Class;"),
    (False, "java/util/ListIterator", "hasNext", "()Z"),
    (False, "java/util/ListIterator", "next", "()Ljava/lang/Object;"),
    (False, "java/util/ListIterator", "remove", "()V"),
    *[
        (False, cls, "listIterator", d)
        for cls in (
            "java/util/List",
            "java/util/ArrayList",
            "java/util/LinkedList",
            "java/util/Vector",
            "java/util/Stack",
            "java/util/AbstractList",
            "java/util/concurrent/CopyOnWriteArrayList",
        )
        for d in ("()Ljava/util/ListIterator;", "(I)Ljava/util/ListIterator;")
    ],
    (False, "java/util/Stack", "push", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    (False, "java/util/Stack", "pop", "()Ljava/lang/Object;"),
    (False, "java/util/Stack", "peek", "()Ljava/lang/Object;"),
    (False, "java/util/Stack", "empty", "()Z"),
    (False, "java/util/Stack", "search", "(Ljava/lang/Object;)I"),
    (True, "com/google/gson/JsonParser", "parseString", "(Ljava/lang/String;)Lcom/google/gson/JsonElement;"),
    (True, "com/google/gson/JsonParser", "parseReader", "(Ljava/io/Reader;)Lcom/google/gson/JsonElement;"),
    (False, "com/google/gson/JsonParser", "parse", "(Ljava/lang/String;)Lcom/google/gson/JsonElement;"),
    (False, "com/google/gson/JsonParser", "parse", "(Ljava/io/Reader;)Lcom/google/gson/JsonElement;"),
    (True, "io/netty/buffer/Unpooled", "buffer", "()Lio/netty/buffer/ByteBuf;"),
    (True, "io/netty/buffer/Unpooled", "buffer", "(I)Lio/netty/buffer/ByteBuf;"),
    (True, "io/netty/buffer/Unpooled", "buffer", "(II)Lio/netty/buffer/ByteBuf;"),
    (True, "io/netty/buffer/Unpooled", "wrappedBuffer", "([B)Lio/netty/buffer/ByteBuf;"),
    (False, "java/util/ServiceLoader", "findFirst", "()Ljava/util/Optional;"),
    (False, "java/util/ServiceLoader", "iterator", "()Ljava/util/Iterator;"),
    (False, "java/util/ServiceLoader", "stream", "()Ljava/util/stream/Stream;"),
    (False, "java/util/ServiceLoader$Provider", "get", "()Ljava/lang/Object;"),
    (False, "java/util/ServiceLoader$Provider", "type", "()Ljava/lang/Class;"),
    (False, "net/neoforged/api/distmarker/Dist", "isClient", "()Z"),
    (False, "net/neoforged/api/distmarker/Dist", "isDedicatedServer", "()Z"),
    (False, "net/minecraftforge/api/distmarker/Dist", "isClient", "()Z"),
    (False, "net/minecraftforge/api/distmarker/Dist", "isDedicatedServer", "()Z"),
    # 12. Wave 2: Apache Commons Validate, oshi Pair/Triplet, Calendar/TimeZone, ServiceLoader(Class,ClassLoader)
    (True, "org/apache/commons/lang3/Validate", "notNull", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    (True, "org/apache/commons/lang3/Validate", "notNull", "(Ljava/lang/Object;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/Object;"),
    (True, "org/apache/commons/lang3/Validate", "isTrue", "(Z)V"),
    (True, "org/apache/commons/lang3/Validate", "isTrue", "(ZLjava/lang/String;J)V"),
    (True, "org/apache/commons/lang3/Validate", "isTrue", "(ZLjava/lang/String;D)V"),
    (True, "org/apache/commons/lang3/Validate", "isTrue", "(ZLjava/lang/String;[Ljava/lang/Object;)V"),
    (True, "org/apache/commons/lang3/Validate", "notEmpty", "(Ljava/lang/CharSequence;)Ljava/lang/CharSequence;"),
    (True, "org/apache/commons/lang3/Validate", "notEmpty", "(Ljava/lang/CharSequence;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/CharSequence;"),
    (True, "org/apache/commons/lang3/Validate", "notEmpty", "(Ljava/util/Collection;)Ljava/util/Collection;"),
    (True, "org/apache/commons/lang3/Validate", "notEmpty", "(Ljava/util/Collection;Ljava/lang/String;[Ljava/lang/Object;)Ljava/util/Collection;"),
    (True, "org/apache/commons/lang3/Validate", "notEmpty", "(Ljava/util/Map;)Ljava/util/Map;"),
    (True, "org/apache/commons/lang3/Validate", "notEmpty", "([Ljava/lang/Object;)[Ljava/lang/Object;"),
    (True, "org/apache/commons/lang3/Validate", "notBlank", "(Ljava/lang/CharSequence;)Ljava/lang/CharSequence;"),
    (True, "org/apache/commons/lang3/Validate", "notBlank", "(Ljava/lang/CharSequence;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/CharSequence;"),
    (True, "org/apache/commons/lang3/Validate", "validState", "(Z)V"),
    (True, "org/apache/commons/lang3/Validate", "validState", "(ZLjava/lang/String;[Ljava/lang/Object;)V"),
    (True, "org/apache/commons/lang3/Validate", "inclusiveBetween", "(JJJ)V"),
    (True, "org/apache/commons/lang3/Validate", "inclusiveBetween", "(JJJLjava/lang/String;)V"),
    (True, "org/apache/commons/lang3/Validate", "inclusiveBetween", "(DDD)V"),
    (True, "org/apache/commons/lang3/Validate", "inclusiveBetween", "(DDDLjava/lang/String;)V"),
    (True, "org/apache/commons/lang3/Validate", "exclusiveBetween", "(JJJ)V"),
    (True, "org/apache/commons/lang3/Validate", "exclusiveBetween", "(DDD)V"),
    (True, "org/apache/commons/lang3/Validate", "finite", "(D)V"),
    (True, "org/apache/commons/lang3/Validate", "finite", "(DLjava/lang/String;[Ljava/lang/Object;)V"),
    (True, "org/apache/commons/lang3/Validate", "notNaN", "(D)V"),
    (True, "org/apache/commons/lang3/Validate", "notNaN", "(DLjava/lang/String;[Ljava/lang/Object;)V"),
    (True, "org/apache/commons/lang3/Validate", "noNullElements", "(Ljava/lang/Iterable;)Ljava/lang/Iterable;"),
    (True, "org/apache/commons/lang3/Validate", "noNullElements", "([Ljava/lang/Object;)[Ljava/lang/Object;"),
    (True, "org/apache/commons/lang3/Validate", "validIndex", "(Ljava/util/Collection;I)Ljava/util/Collection;"),
    (True, "org/apache/commons/lang3/Validate", "validIndex", "([Ljava/lang/Object;I)[Ljava/lang/Object;"),
    (False, "oshi/util/tuples/Pair", "getA", "()Ljava/lang/Object;"),
    (False, "oshi/util/tuples/Pair", "getB", "()Ljava/lang/Object;"),
    (False, "oshi/util/tuples/Triplet", "getA", "()Ljava/lang/Object;"),
    (False, "oshi/util/tuples/Triplet", "getB", "()Ljava/lang/Object;"),
    (False, "oshi/util/tuples/Triplet", "getC", "()Ljava/lang/Object;"),
    (True, "java/util/Calendar", "getInstance", "()Ljava/util/Calendar;"),
    (True, "java/util/Calendar", "getInstance", "(Ljava/util/TimeZone;)Ljava/util/Calendar;"),
    (True, "java/util/Calendar", "getInstance", "(Ljava/util/Locale;)Ljava/util/Calendar;"),
    (True, "java/util/Calendar", "getInstance", "(Ljava/util/TimeZone;Ljava/util/Locale;)Ljava/util/Calendar;"),
    (False, "java/util/Calendar", "get", "(I)I"),
    (False, "java/util/Calendar", "set", "(II)V"),
    (False, "java/util/Calendar", "set", "(III)V"),
    (False, "java/util/Calendar", "set", "(IIIIII)V"),
    (False, "java/util/Calendar", "getTimeInMillis", "()J"),
    (False, "java/util/Calendar", "setTimeInMillis", "(J)V"),
    (False, "java/util/Calendar", "getTime", "()Ljava/util/Date;"),
    (False, "java/util/Calendar", "setTime", "(Ljava/util/Date;)V"),
    (False, "java/util/Calendar", "add", "(II)V"),
    (False, "java/util/Calendar", "setTimeZone", "(Ljava/util/TimeZone;)V"),
    (True, "java/util/TimeZone", "getTimeZone", "(Ljava/lang/String;)Ljava/util/TimeZone;"),
    (True, "java/util/TimeZone", "getDefault", "()Ljava/util/TimeZone;"),
    (False, "java/util/TimeZone", "getID", "()Ljava/lang/String;"),
    # Wave 3: MapCodec.recursive, Util.fetchChoiceType, StreamSupport/Spliterators,
    # StringBuilder/StringBuffer full sub-ops, Apache Commons Lang3 ArrayUtils
    (True, "com/mojang/serialization/MapCodec", "recursive", "(Ljava/lang/String;Ljava/util/function/Function;)Lcom/mojang/serialization/MapCodec;"),
    (True, "net/minecraft/Util", "fetchChoiceType", "(Lcom/mojang/datafixers/DSL$TypeReference;Ljava/lang/String;)Lcom/mojang/datafixers/types/Type;"),
    (True, "java/util/stream/StreamSupport", "stream", "(Ljava/util/Spliterator;Z)Ljava/util/stream/Stream;"),
    (True, "java/util/Spliterators", "emptySpliterator", "()Ljava/util/Spliterator;"),
    (True, "java/util/Spliterators", "spliteratorUnknownSize", "(Ljava/util/Iterator;I)Ljava/util/Spliterator;"),
    *[
        (False, cls, m, d)
        for cls in ("java/lang/StringBuilder", "java/lang/StringBuffer")
        for m, d in (
            ("append", f"(Ljava/lang/CharSequence;II)L{cls};"),
            ("append", f"([C)L{cls};"),
            ("append", f"([CII)L{cls};"),
            ("append", f"(Ljava/lang/String;)L{cls};"),
            ("append", f"(Ljava/lang/Object;)L{cls};"),
            ("append", f"(Ljava/lang/CharSequence;)L{cls};"),
            ("append", f"(Z)L{cls};"),
            ("append", f"(C)L{cls};"),
            ("append", f"(I)L{cls};"),
            ("append", f"(J)L{cls};"),
            ("append", f"(F)L{cls};"),
            ("append", f"(D)L{cls};"),
            ("appendCodePoint", f"(I)L{cls};"),
            ("delete", f"(II)L{cls};"),
            ("deleteCharAt", f"(I)L{cls};"),
            ("replace", f"(IILjava/lang/String;)L{cls};"),
            ("insert", f"(ILjava/lang/String;)L{cls};"),
            ("insert", f"(ILjava/lang/Object;)L{cls};"),
            ("insert", f"(ILjava/lang/CharSequence;)L{cls};"),
            ("insert", f"(IC)L{cls};"),
            ("insert", f"(II)L{cls};"),
            ("insert", f"(IZ)L{cls};"),
            ("reverse", f"()L{cls};"),
            ("charAt", "(I)C"),
            ("setCharAt", "(IC)V"),
            ("substring", "(I)Ljava/lang/String;"),
            ("substring", "(II)Ljava/lang/String;"),
            ("indexOf", "(Ljava/lang/String;)I"),
            ("lastIndexOf", "(Ljava/lang/String;)I"),
            ("toString", "()Ljava/lang/String;"),
            ("length", "()I"),
            ("isEmpty", "()Z"),
            ("setLength", "(I)V"),
        )
    ],
    *[
        (True, "org/apache/commons/lang3/ArrayUtils", m, d)
        for m, d in (
            ("add", "([Ljava/lang/Object;Ljava/lang/Object;)[Ljava/lang/Object;"),
            ("add", "([II)[I"), ("add", "([BB)[B"), ("add", "([SS)[S"),
            ("add", "([CC)[C"), ("add", "([ZZ)[Z"), ("add", "([FF)[F"),
            ("add", "([JJ)[J"), ("add", "([DD)[D"),
            ("addAll", "([Ljava/lang/Object;[Ljava/lang/Object;)[Ljava/lang/Object;"),
            ("addAll", "([I[I)[I"), ("addAll", "([B[B)[B"), ("addAll", "([S[S)[S"),
            ("addAll", "([C[C)[C"), ("addAll", "([Z[Z)[Z"), ("addAll", "([F[F)[F"),
            ("addAll", "([J[J)[J"), ("addAll", "([D[D)[D"),
            ("indexOf", "([Ljava/lang/Object;Ljava/lang/Object;)I"),
            ("indexOf", "([II)I"), ("indexOf", "([BB)I"), ("indexOf", "([SS)I"),
            ("indexOf", "([CC)I"), ("indexOf", "([ZZ)I"), ("indexOf", "([FF)I"),
            ("indexOf", "([JJ)I"), ("indexOf", "([DD)I"),
            ("contains", "([Ljava/lang/Object;Ljava/lang/Object;)Z"),
            ("contains", "([II)Z"), ("contains", "([BB)Z"), ("contains", "([SS)Z"),
            ("contains", "([CC)Z"), ("contains", "([ZZ)Z"), ("contains", "([FF)Z"),
            ("contains", "([JJ)Z"), ("contains", "([DD)Z"),
            ("remove", "([Ljava/lang/Object;I)[Ljava/lang/Object;"),
            ("remove", "([II)[I"), ("remove", "([BI)[B"), ("remove", "([SI)[S"),
            ("remove", "([CI)[C"), ("remove", "([ZI)[Z"), ("remove", "([FI)[F"),
            ("remove", "([JI)[J"), ("remove", "([DI)[D"),
            ("removeElement", "([Ljava/lang/Object;Ljava/lang/Object;)[Ljava/lang/Object;"),
            ("removeElement", "([II)[I"), ("removeElement", "([BB)[B"), ("removeElement", "([SS)[S"),
            ("removeElement", "([CC)[C"), ("removeElement", "([ZZ)[Z"), ("removeElement", "([FF)[F"),
            ("removeElement", "([JJ)[J"), ("removeElement", "([DD)[D"),
            ("subarray", "([Ljava/lang/Object;II)[Ljava/lang/Object;"),
            ("subarray", "([III)[I"), ("subarray", "([BII)[B"), ("subarray", "([SII)[S"),
            ("subarray", "([CII)[C"), ("subarray", "([ZII)[Z"), ("subarray", "([FII)[F"),
            ("subarray", "([JII)[J"), ("subarray", "([DII)[D"),
            ("reverse", "([Ljava/lang/Object;)V"),
            ("reverse", "([I)V"), ("reverse", "([B)V"), ("reverse", "([S)V"),
            ("reverse", "([C)V"), ("reverse", "([Z)V"), ("reverse", "([F)V"),
            ("reverse", "([J)V"), ("reverse", "([D)V"),
            ("toObject", "([I)[Ljava/lang/Integer;"), ("toObject", "([B)[Ljava/lang/Byte;"),
            ("toObject", "([S)[Ljava/lang/Short;"), ("toObject", "([C)[Ljava/lang/Character;"),
            ("toObject", "([Z)[Ljava/lang/Boolean;"), ("toObject", "([F)[Ljava/lang/Float;"),
            ("toObject", "([J)[Ljava/lang/Long;"), ("toObject", "([D)[Ljava/lang/Double;"),
            ("toPrimitive", "([Ljava/lang/Integer;)[I"), ("toPrimitive", "([Ljava/lang/Byte;)[B"),
            ("toPrimitive", "([Ljava/lang/Short;)[S"), ("toPrimitive", "([Ljava/lang/Character;)[C"),
            ("toPrimitive", "([Ljava/lang/Boolean;)[Z"), ("toPrimitive", "([Ljava/lang/Float;)[F"),
            ("toPrimitive", "([Ljava/lang/Long;)[J"), ("toPrimitive", "([Ljava/lang/Double;)[D"),
            ("clone", "([Ljava/lang/Object;)[Ljava/lang/Object;"),
            ("clone", "([I)[I"), ("clone", "([B)[B"), ("clone", "([S)[S"),
            ("clone", "([C)[C"), ("clone", "([Z)[Z"), ("clone", "([F)[F"),
            ("clone", "([J)[J"), ("clone", "([D)[D"),
            ("isEmpty", "([Ljava/lang/Object;)Z"), ("isEmpty", "([I)Z"), ("isEmpty", "([B)Z"),
            ("isEmpty", "([S)Z"), ("isEmpty", "([C)Z"), ("isEmpty", "([Z)Z"),
            ("isEmpty", "([F)Z"), ("isEmpty", "([J)Z"), ("isEmpty", "([D)Z"),
            ("isNotEmpty", "([Ljava/lang/Object;)Z"), ("isNotEmpty", "([I)Z"), ("isNotEmpty", "([B)Z"),
            ("isNotEmpty", "([S)Z"), ("isNotEmpty", "([C)Z"), ("isNotEmpty", "([Z)Z"),
            ("isNotEmpty", "([F)Z"), ("isNotEmpty", "([J)Z"), ("isNotEmpty", "([D)Z"),
        )
    ],
    # Wave 4: Oshi Quartet/Quintet, BreakIterator, joptsimple Strings, Util shuffle/random/iterable,
    # ThreadLocal, ArrayList capacity, ListIterator bidirectional ops, Optional.or, Stream builder/generate,
    # DateTimeFormatter.
    (False, "oshi/util/tuples/Quartet", "getA", "()Ljava/lang/Object;"),
    (False, "oshi/util/tuples/Quartet", "getB", "()Ljava/lang/Object;"),
    (False, "oshi/util/tuples/Quartet", "getC", "()Ljava/lang/Object;"),
    (False, "oshi/util/tuples/Quartet", "getD", "()Ljava/lang/Object;"),
    (False, "oshi/util/tuples/Quintet", "getA", "()Ljava/lang/Object;"),
    (False, "oshi/util/tuples/Quintet", "getB", "()Ljava/lang/Object;"),
    (False, "oshi/util/tuples/Quintet", "getC", "()Ljava/lang/Object;"),
    (False, "oshi/util/tuples/Quintet", "getD", "()Ljava/lang/Object;"),
    (False, "oshi/util/tuples/Quintet", "getE", "()Ljava/lang/Object;"),
    (True, "java/text/BreakIterator", "getLineInstance", "()Ljava/text/BreakIterator;"),
    (True, "java/text/BreakIterator", "getLineInstance", "(Ljava/util/Locale;)Ljava/text/BreakIterator;"),
    (True, "java/text/BreakIterator", "getWordInstance", "()Ljava/text/BreakIterator;"),
    (True, "java/text/BreakIterator", "getWordInstance", "(Ljava/util/Locale;)Ljava/text/BreakIterator;"),
    (True, "java/text/BreakIterator", "getCharacterInstance", "()Ljava/text/BreakIterator;"),
    (True, "java/text/BreakIterator", "getCharacterInstance", "(Ljava/util/Locale;)Ljava/text/BreakIterator;"),
    (True, "java/text/BreakIterator", "getSentenceInstance", "()Ljava/text/BreakIterator;"),
    (True, "java/text/BreakIterator", "getSentenceInstance", "(Ljava/util/Locale;)Ljava/text/BreakIterator;"),
    (False, "java/text/BreakIterator", "setText", "(Ljava/lang/String;)V"),
    (False, "java/text/BreakIterator", "first", "()I"),
    (False, "java/text/BreakIterator", "last", "()I"),
    (False, "java/text/BreakIterator", "next", "()I"),
    (False, "java/text/BreakIterator", "next", "(I)I"),
    (False, "java/text/BreakIterator", "previous", "()I"),
    (False, "java/text/BreakIterator", "current", "()I"),
    (False, "java/text/BreakIterator", "following", "(I)I"),
    (False, "java/text/BreakIterator", "preceding", "(I)I"),
    (False, "java/text/BreakIterator", "isBoundary", "(I)Z"),
    (True, "joptsimple/internal/Strings", "repeat", "(CI)Ljava/lang/String;"),
    (True, "joptsimple/internal/Strings", "isNullOrEmpty", "(Ljava/lang/String;)Z"),
    (True, "joptsimple/internal/Strings", "join", "(Ljava/lang/Iterable;Ljava/lang/String;)Ljava/lang/String;"),
    (True, "joptsimple/internal/Strings", "join", "([Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"),
    (True, "net/minecraft/Util", "shuffle", "(Ljava/util/List;Lnet/minecraft/util/RandomSource;)V"),
    (True, "net/minecraft/Util", "shuffledCopy", "([Ljava/lang/Object;Lnet/minecraft/util/RandomSource;)Ljava/util/List;"),
    (True, "net/minecraft/Util", "shuffledCopy", "(Lit/unimi/dsi/fastutil/objects/ObjectArrayList;Lnet/minecraft/util/RandomSource;)Ljava/util/List;"),
    (True, "net/minecraft/Util", "getRandom", "(Ljava/util/List;Lnet/minecraft/util/RandomSource;)Ljava/lang/Object;"),
    (True, "net/minecraft/Util", "getRandom", "([Ljava/lang/Object;Lnet/minecraft/util/RandomSource;)Ljava/lang/Object;"),
    (True, "net/minecraft/Util", "getRandomSafe", "(Ljava/util/List;Lnet/minecraft/util/RandomSource;)Ljava/util/Optional;"),
    (True, "net/minecraft/Util", "findNextInIterable", "(Ljava/lang/Iterable;Ljava/lang/Object;)Ljava/lang/Object;"),
    (True, "net/minecraft/Util", "findPreviousInIterable", "(Ljava/lang/Iterable;Ljava/lang/Object;)Ljava/lang/Object;"),
    (True, "java/lang/ThreadLocal", "withInitial", "(Ljava/util/function/Supplier;)Ljava/lang/ThreadLocal;"),
    (False, "java/lang/ThreadLocal", "get", "()Ljava/lang/Object;"),
    (False, "java/lang/ThreadLocal", "set", "(Ljava/lang/Object;)V"),
    (False, "java/lang/ThreadLocal", "remove", "()V"),
    (False, "java/util/ArrayList", "trimToSize", "()V"),
    (False, "java/util/ArrayList", "ensureCapacity", "(I)V"),
    (False, "java/util/ListIterator", "set", "(Ljava/lang/Object;)V"),
    (False, "java/util/ListIterator", "add", "(Ljava/lang/Object;)V"),
    (False, "java/util/ListIterator", "hasPrevious", "()Z"),
    (False, "java/util/ListIterator", "previous", "()Ljava/lang/Object;"),
    (False, "java/util/ListIterator", "nextIndex", "()I"),
    (False, "java/util/ListIterator", "previousIndex", "()I"),
    (False, "java/util/Optional", "or", "(Ljava/util/function/Supplier;)Ljava/util/Optional;"),
    (True, "java/util/stream/Stream", "builder", "()Ljava/util/stream/Stream$Builder;"),
    (False, "java/util/stream/Stream$Builder", "add", "(Ljava/lang/Object;)Ljava/util/stream/Stream$Builder;"),
    (False, "java/util/stream/Stream$Builder", "accept", "(Ljava/lang/Object;)V"),
    (False, "java/util/stream/Stream$Builder", "build", "()Ljava/util/stream/Stream;"),
    (True, "java/util/stream/Stream", "generate", "(Ljava/util/function/Supplier;)Ljava/util/stream/Stream;"),
    (True, "java/time/format/DateTimeFormatter", "ofPattern", "(Ljava/lang/String;)Ljava/time/format/DateTimeFormatter;"),
    (True, "java/time/format/DateTimeFormatter", "ofPattern", "(Ljava/lang/String;Ljava/util/Locale;)Ljava/time/format/DateTimeFormatter;"),
    (False, "java/time/format/DateTimeFormatter", "format", "(Ljava/time/temporal/TemporalAccessor;)Ljava/lang/String;"),
    # Wave 5: Closed-JAR ResourceBundle, Guava AtomicDouble, Util.isSymmetrical, safe Connection queries,
    # Throwable.setStackTrace, Map$Entry comparators/setValue, Functional combinators, Stream iter/spliterator,
    # Collection.containsAll, Map.replaceAll, Format.format, org/slf4j/event/Level, Kotlin Intrinsics, DistExecutor.
    (True, "java/util/ResourceBundle", "getBundle", "(Ljava/lang/String;)Ljava/util/ResourceBundle;"),
    (True, "java/util/ResourceBundle", "getBundle", "(Ljava/lang/String;Ljava/util/Locale;)Ljava/util/ResourceBundle;"),
    (True, "java/util/ResourceBundle", "getBundle", "(Ljava/lang/String;Ljava/util/Locale;Ljava/lang/ClassLoader;)Ljava/util/ResourceBundle;"),
    (False, "java/util/ResourceBundle", "getString", "(Ljava/lang/String;)Ljava/lang/String;"),
    (False, "java/util/ResourceBundle", "containsKey", "(Ljava/lang/String;)Z"),
    (False, "java/util/ResourceBundle", "keySet", "()Ljava/util/Set;"),
    (False, "java/util/ResourceBundle", "getObject", "(Ljava/lang/String;)Ljava/lang/Object;"),
    (False, "com/google/common/util/concurrent/AtomicDouble", "get", "()D"),
    (False, "com/google/common/util/concurrent/AtomicDouble", "doubleValue", "()D"),
    (False, "com/google/common/util/concurrent/AtomicDouble", "set", "(D)V"),
    (False, "com/google/common/util/concurrent/AtomicDouble", "lazySet", "(D)V"),
    (False, "com/google/common/util/concurrent/AtomicDouble", "getAndSet", "(D)D"),
    (False, "com/google/common/util/concurrent/AtomicDouble", "addAndGet", "(D)D"),
    (False, "com/google/common/util/concurrent/AtomicDouble", "getAndAdd", "(D)D"),
    (False, "com/google/common/util/concurrent/AtomicDouble", "compareAndSet", "(DD)Z"),
    (False, "com/google/common/util/concurrent/AtomicDouble", "weakCompareAndSet", "(DD)Z"),
    (False, "com/google/common/util/concurrent/AtomicDouble", "intValue", "()I"),
    (False, "com/google/common/util/concurrent/AtomicDouble", "longValue", "()J"),
    (False, "com/google/common/util/concurrent/AtomicDouble", "floatValue", "()F"),
    (True, "net/minecraft/Util", "isSymmetrical", "(IILjava/util/List;)Z"),
    (False, "net/minecraft/network/Connection", "isConnected", "()Z"),
    (False, "net/minecraft/network/Connection", "isMemoryConnection", "()Z"),
    (False, "net/minecraft/network/Connection", "isEncrypted", "()Z"),
    (False, "net/minecraft/network/Connection", "getReceiving", "()Lnet/minecraft/network/protocol/PacketFlow;"),
    (False, "net/minecraft/network/Connection", "getSending", "()Lnet/minecraft/network/protocol/PacketFlow;"),
    (False, "net/minecraft/network/Connection", "isConnecting", "()Z"),
    *[
        (False, cls, "setStackTrace", "([Ljava/lang/StackTraceElement;)V")
        for cls in ("java/lang/Throwable", "java/lang/Exception", "java/lang/RuntimeException")
    ],
    (True, "java/util/Map$Entry", "comparingByKey", "()Ljava/util/Comparator;"),
    (True, "java/util/Map$Entry", "comparingByValue", "()Ljava/util/Comparator;"),
    (True, "java/util/Map$Entry", "comparingByKey", "(Ljava/util/Comparator;)Ljava/util/Comparator;"),
    (True, "java/util/Map$Entry", "comparingByValue", "(Ljava/util/Comparator;)Ljava/util/Comparator;"),
    (False, "java/util/Map$Entry", "setValue", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    (False, "java/util/function/Predicate", "negate", "()Ljava/util/function/Predicate;"),
    (False, "java/util/function/Predicate", "and", "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;"),
    (False, "java/util/function/Predicate", "or", "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;"),
    (True, "java/util/function/Predicate", "not", "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;"),
    (True, "java/util/function/Predicate", "isEqual", "(Ljava/lang/Object;)Ljava/util/function/Predicate;"),
    *[
        (False, cls, m, "(Ljava/util/function/Function;)Ljava/util/function/Function;")
        for cls in ("java/util/function/Function", "java/util/function/UnaryOperator")
        for m in ("andThen", "compose")
    ],
    (False, "java/util/function/Consumer", "andThen", "(Ljava/util/function/Consumer;)Ljava/util/function/Consumer;"),
    (False, "java/util/function/BiConsumer", "andThen", "(Ljava/util/function/BiConsumer;)Ljava/util/function/BiConsumer;"),
    (False, "java/util/function/BiPredicate", "negate", "()Ljava/util/function/BiPredicate;"),
    (False, "java/util/function/BiPredicate", "and", "(Ljava/util/function/BiPredicate;)Ljava/util/function/BiPredicate;"),
    (False, "java/util/function/BiPredicate", "or", "(Ljava/util/function/BiPredicate;)Ljava/util/function/BiPredicate;"),
    *[
        (False, cls, "iterator", d)
        for cls in (
            "java/util/stream/Stream",
            "java/util/stream/BaseStream",
            "java/util/stream/IntStream",
            "java/util/stream/LongStream",
            "java/util/stream/DoubleStream",
        )
        for d in (
            "()Ljava/util/Iterator;",
            "()Ljava/util/PrimitiveIterator$OfInt;",
            "()Ljava/util/PrimitiveIterator$OfLong;",
            "()Ljava/util/PrimitiveIterator$OfDouble;",
        )
    ],
    *[
        (False, cls, "spliterator", d)
        for cls in (
            "java/util/stream/Stream",
            "java/util/stream/BaseStream",
            "java/util/stream/IntStream",
            "java/util/stream/LongStream",
            "java/util/stream/DoubleStream",
        )
        for d in (
            "()Ljava/util/Spliterator;",
            "()Ljava/util/Spliterator$OfInt;",
            "()Ljava/util/Spliterator$OfLong;",
            "()Ljava/util/Spliterator$OfDouble;",
        )
    ],
    *[
        (False, cls, "containsAll", "(Ljava/util/Collection;)Z")
        for cls in (
            "java/util/Collection",
            "java/util/AbstractCollection",
            "java/util/AbstractList",
            "java/util/AbstractSet",
            "java/util/List",
            "java/util/ArrayList",
            "java/util/LinkedList",
            "java/util/Set",
            "java/util/HashSet",
            "java/util/LinkedHashSet",
            "java/util/TreeSet",
        )
    ],
    *[
        (False, cls, "replaceAll", "(Ljava/util/function/BiFunction;)V")
        for cls in (
            "java/util/Map",
            "java/util/AbstractMap",
            "java/util/HashMap",
            "java/util/LinkedHashMap",
            "java/util/TreeMap",
            "java/util/concurrent/ConcurrentHashMap",
            "java/util/concurrent/ConcurrentMap",
        )
    ],
    *[
        (False, cls, "format", "(Ljava/lang/Object;)Ljava/lang/String;")
        for cls in (
            "java/text/Format",
            "java/text/NumberFormat",
            "java/text/DecimalFormat",
            "java/text/DateFormat",
            "java/text/SimpleDateFormat",
        )
    ],
    (True, "org/slf4j/event/Level", "values", "()[Lorg/slf4j/event/Level;"),
    (True, "org/slf4j/event/Level", "valueOf", "(Ljava/lang/String;)Lorg/slf4j/event/Level;"),
    (True, "org/slf4j/event/Level", "intToLevel", "(I)Lorg/slf4j/event/Level;"),
    (False, "org/slf4j/event/Level", "toInt", "()I"),
    (False, "org/slf4j/event/Level", "ordinal", "()I"),
    (False, "org/slf4j/event/Level", "name", "()Ljava/lang/String;"),
    (False, "org/slf4j/event/Level", "toString", "()Ljava/lang/String;"),
    (True, "kotlin/jvm/internal/Intrinsics", "throwUninitializedPropertyAccessException", "(Ljava/lang/String;)V"),
    *[
        (True, cls, m, d)
        for cls in ("net/minecraftforge/fml/DistExecutor", "net/neoforged/fml/DistExecutor")
        for m in ("unsafeRunWhenOn", "safeRunWhenOn", "runWhenOn")
        for d in (
            "(Lnet/minecraftforge/api/distmarker/Dist;Ljava/util/function/Supplier;)V",
            "(Lnet/neoforged/api/distmarker/Dist;Ljava/util/function/Supplier;)V",
        )
    ],
    # Wave 5E: Netty FastThreadLocal
    (False, "io/netty/util/concurrent/FastThreadLocal", "get", "()Ljava/lang/Object;"),
    (False, "io/netty/util/concurrent/FastThreadLocal", "set", "(Ljava/lang/Object;)V"),
    (False, "io/netty/util/concurrent/FastThreadLocal", "remove", "()V"),
    # Wave 5E: Guava ImmutableList/Set/Map/BiMap/Sorted* Builders
    (True, "com/google/common/collect/ImmutableList", "builder", "()Lcom/google/common/collect/ImmutableList$Builder;"),
    (True, "com/google/common/collect/ImmutableList", "builderWithExpectedSize", "(I)Lcom/google/common/collect/ImmutableList$Builder;"),
    (True, "com/google/common/collect/ImmutableSet", "builder", "()Lcom/google/common/collect/ImmutableSet$Builder;"),
    (True, "com/google/common/collect/ImmutableSet", "builderWithExpectedSize", "(I)Lcom/google/common/collect/ImmutableSet$Builder;"),
    (True, "com/google/common/collect/ImmutableSortedSet", "naturalOrder", "()Lcom/google/common/collect/ImmutableSortedSet$Builder;"),
    (True, "com/google/common/collect/ImmutableSortedSet", "reverseOrder", "()Lcom/google/common/collect/ImmutableSortedSet$Builder;"),
    (True, "com/google/common/collect/ImmutableSortedSet", "orderedBy", "(Ljava/util/Comparator;)Lcom/google/common/collect/ImmutableSortedSet$Builder;"),
    (True, "com/google/common/collect/ImmutableMap", "builder", "()Lcom/google/common/collect/ImmutableMap$Builder;"),
    (True, "com/google/common/collect/ImmutableMap", "builderWithExpectedSize", "(I)Lcom/google/common/collect/ImmutableMap$Builder;"),
    (True, "com/google/common/collect/ImmutableBiMap", "builder", "()Lcom/google/common/collect/ImmutableBiMap$Builder;"),
    (True, "com/google/common/collect/ImmutableBiMap", "builderWithExpectedSize", "(I)Lcom/google/common/collect/ImmutableBiMap$Builder;"),
    (True, "com/google/common/collect/ImmutableSortedMap", "naturalOrder", "()Lcom/google/common/collect/ImmutableSortedMap$Builder;"),
    (True, "com/google/common/collect/ImmutableSortedMap", "reverseOrder", "()Lcom/google/common/collect/ImmutableSortedMap$Builder;"),
    (True, "com/google/common/collect/ImmutableSortedMap", "orderedBy", "(Ljava/util/Comparator;)Lcom/google/common/collect/ImmutableSortedMap$Builder;"),
    *[
        (False, cls, "add", f"(Ljava/lang/Object;)L{ret};")
        for cls in (
            "com/google/common/collect/ImmutableList$Builder",
            "com/google/common/collect/ImmutableSet$Builder",
            "com/google/common/collect/ImmutableSortedSet$Builder",
            "com/google/common/collect/ImmutableCollection$Builder",
            "com/google/common/collect/ImmutableCollection$ArrayBasedBuilder",
        )
        for ret in (
            "com/google/common/collect/ImmutableList$Builder",
            "com/google/common/collect/ImmutableSet$Builder",
            "com/google/common/collect/ImmutableSortedSet$Builder",
            "com/google/common/collect/ImmutableCollection$Builder",
            "com/google/common/collect/ImmutableCollection$ArrayBasedBuilder",
        )
    ],
    *[
        (False, cls, m, f"({arg})L{ret};")
        for cls in (
            "com/google/common/collect/ImmutableList$Builder",
            "com/google/common/collect/ImmutableSet$Builder",
            "com/google/common/collect/ImmutableSortedSet$Builder",
            "com/google/common/collect/ImmutableCollection$Builder",
            "com/google/common/collect/ImmutableCollection$ArrayBasedBuilder",
        )
        for m in ("add", "addAll")
        for arg in ("[Ljava/lang/Object;", "Ljava/lang/Iterable;", "Ljava/util/Iterator;")
        for ret in (
            "com/google/common/collect/ImmutableList$Builder",
            "com/google/common/collect/ImmutableSet$Builder",
            "com/google/common/collect/ImmutableSortedSet$Builder",
            "com/google/common/collect/ImmutableCollection$Builder",
        )
    ],
    *[
        (False, cls, "put", f"(Ljava/lang/Object;Ljava/lang/Object;)L{ret};")
        for cls in (
            "com/google/common/collect/ImmutableMap$Builder",
            "com/google/common/collect/ImmutableBiMap$Builder",
            "com/google/common/collect/ImmutableSortedMap$Builder",
        )
        for ret in (
            "com/google/common/collect/ImmutableMap$Builder",
            "com/google/common/collect/ImmutableBiMap$Builder",
            "com/google/common/collect/ImmutableSortedMap$Builder",
        )
    ],
    *[
        (False, cls, m, f"({arg})L{ret};")
        for cls in (
            "com/google/common/collect/ImmutableMap$Builder",
            "com/google/common/collect/ImmutableBiMap$Builder",
            "com/google/common/collect/ImmutableSortedMap$Builder",
        )
        for m in ("put", "putAll")
        for arg in ("Ljava/util/Map$Entry;", "Ljava/util/Map;", "Ljava/lang/Iterable;")
        for ret in (
            "com/google/common/collect/ImmutableMap$Builder",
            "com/google/common/collect/ImmutableBiMap$Builder",
            "com/google/common/collect/ImmutableSortedMap$Builder",
        )
    ],
    *[
        (False, cls, m, f"()L{ret};")
        for cls in (
            "com/google/common/collect/ImmutableList$Builder",
            "com/google/common/collect/ImmutableSet$Builder",
            "com/google/common/collect/ImmutableSortedSet$Builder",
            "com/google/common/collect/ImmutableCollection$Builder",
            "com/google/common/collect/ImmutableMap$Builder",
            "com/google/common/collect/ImmutableBiMap$Builder",
            "com/google/common/collect/ImmutableSortedMap$Builder",
        )
        for m in ("build", "buildOrThrow", "buildKeepingLast")
        for ret in (
            "com/google/common/collect/ImmutableList",
            "com/google/common/collect/ImmutableSet",
            "com/google/common/collect/ImmutableSortedSet",
            "com/google/common/collect/ImmutableCollection",
            "com/google/common/collect/ImmutableMap",
            "com/google/common/collect/ImmutableBiMap",
            "com/google/common/collect/ImmutableSortedMap",
        )
    ],
    # Wave 5E: org/apache/logging/log4j/Level & StandardLevel
    (True, "org/apache/logging/log4j/Level", "values", "()[Lorg/apache/logging/log4j/Level;"),
    (True, "org/apache/logging/log4j/spi/StandardLevel", "values", "()[Lorg/apache/logging/log4j/spi/StandardLevel;"),
    (True, "org/apache/logging/log4j/Level", "valueOf", "(Ljava/lang/String;)Lorg/apache/logging/log4j/Level;"),
    (True, "org/apache/logging/log4j/Level", "toLevel", "(Ljava/lang/String;)Lorg/apache/logging/log4j/Level;"),
    (True, "org/apache/logging/log4j/Level", "getLevel", "(Ljava/lang/String;)Lorg/apache/logging/log4j/Level;"),
    (True, "org/apache/logging/log4j/Level", "toLevel", "(Ljava/lang/String;Lorg/apache/logging/log4j/Level;)Lorg/apache/logging/log4j/Level;"),
    (True, "org/apache/logging/log4j/spi/StandardLevel", "valueOf", "(Ljava/lang/String;)Lorg/apache/logging/log4j/spi/StandardLevel;"),
    (True, "org/apache/logging/log4j/spi/StandardLevel", "getStandardLevel", "(I)Lorg/apache/logging/log4j/spi/StandardLevel;"),
    (False, "org/apache/logging/log4j/Level", "intLevel", "()I"),
    (False, "org/apache/logging/log4j/spi/StandardLevel", "intLevel", "()I"),
    (False, "org/apache/logging/log4j/Level", "name", "()Ljava/lang/String;"),
    (False, "org/apache/logging/log4j/Level", "toString", "()Ljava/lang/String;"),
    (False, "org/apache/logging/log4j/spi/StandardLevel", "name", "()Ljava/lang/String;"),
    (False, "org/apache/logging/log4j/spi/StandardLevel", "toString", "()Ljava/lang/String;"),
    (False, "org/apache/logging/log4j/Level", "isMoreSpecificThan", "(Lorg/apache/logging/log4j/Level;)Z"),
    (False, "org/apache/logging/log4j/Level", "isLessSpecificThan", "(Lorg/apache/logging/log4j/Level;)Z"),
    (False, "org/apache/logging/log4j/Level", "isInRange", "(Lorg/apache/logging/log4j/Level;Lorg/apache/logging/log4j/Level;)Z"),
    (False, "org/apache/logging/log4j/Level", "getStandardLevel", "()Lorg/apache/logging/log4j/spi/StandardLevel;"),
    # Wave 5E: java/text/MessageFormat
    (True, "java/text/MessageFormat", "format", "(Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;"),
    (False, "java/text/MessageFormat", "format", "(Ljava/lang/Object;)Ljava/lang/String;"),
    (False, "java/text/MessageFormat", "format", "([Ljava/lang/Object;)Ljava/lang/String;"),
    # Wave 5E: Pure java/time value types
    (True, "java/time/Instant", "now", "()Ljava/time/Instant;"),
    (True, "java/time/ZonedDateTime", "now", "()Ljava/time/ZonedDateTime;"),
    (True, "java/time/OffsetDateTime", "now", "()Ljava/time/OffsetDateTime;"),
    (True, "java/time/LocalDateTime", "now", "()Ljava/time/LocalDateTime;"),
    (True, "java/time/LocalDate", "now", "()Ljava/time/LocalDate;"),
    (True, "java/time/LocalTime", "now", "()Ljava/time/LocalTime;"),
    (True, "java/time/ZoneId", "systemDefault", "()Ljava/time/ZoneId;"),
    (True, "java/time/ZoneId", "of", "(Ljava/lang/String;)Ljava/time/ZoneId;"),
    (True, "java/time/ZoneOffset", "of", "(Ljava/lang/String;)Ljava/time/ZoneOffset;"),
    (True, "java/time/ZoneOffset", "ofTotalSeconds", "(I)Ljava/time/ZoneOffset;"),
    (True, "java/time/Instant", "parse", "(Ljava/lang/CharSequence;)Ljava/time/Instant;"),
    (True, "java/time/ZonedDateTime", "parse", "(Ljava/lang/CharSequence;)Ljava/time/ZonedDateTime;"),
    (True, "java/time/OffsetDateTime", "parse", "(Ljava/lang/CharSequence;)Ljava/time/OffsetDateTime;"),
    (True, "java/time/LocalDateTime", "parse", "(Ljava/lang/CharSequence;)Ljava/time/LocalDateTime;"),
    (True, "java/time/LocalDate", "parse", "(Ljava/lang/CharSequence;)Ljava/time/LocalDate;"),
    (True, "java/time/LocalTime", "parse", "(Ljava/lang/CharSequence;)Ljava/time/LocalTime;"),
    (True, "java/time/ZonedDateTime", "now", "(Ljava/time/ZoneId;)Ljava/time/ZonedDateTime;"),
    (True, "java/time/OffsetDateTime", "now", "(Ljava/time/ZoneId;)Ljava/time/OffsetDateTime;"),
    (True, "java/time/LocalDateTime", "now", "(Ljava/time/ZoneId;)Ljava/time/LocalDateTime;"),
    (True, "java/time/LocalDate", "now", "(Ljava/time/ZoneId;)Ljava/time/LocalDate;"),
    (True, "java/time/LocalTime", "now", "(Ljava/time/ZoneId;)Ljava/time/LocalTime;"),
    (True, "java/time/Instant", "ofEpochMilli", "(J)Ljava/time/Instant;"),
    (True, "java/time/Instant", "ofEpochSecond", "(J)Ljava/time/Instant;"),
    (False, "java/time/ZonedDateTime", "toInstant", "()Ljava/time/Instant;"),
    (False, "java/time/OffsetDateTime", "toInstant", "()Ljava/time/Instant;"),
    (False, "java/time/chrono/ChronoZonedDateTime", "toInstant", "()Ljava/time/Instant;"),
    (False, "java/time/ZonedDateTime", "toLocalDateTime", "()Ljava/time/LocalDateTime;"),
    (False, "java/time/OffsetDateTime", "toLocalDateTime", "()Ljava/time/LocalDateTime;"),
    (False, "java/time/ZonedDateTime", "toLocalDate", "()Ljava/time/LocalDate;"),
    (False, "java/time/OffsetDateTime", "toLocalDate", "()Ljava/time/LocalDate;"),
    (False, "java/time/LocalDateTime", "toLocalDate", "()Ljava/time/LocalDate;"),
    (False, "java/time/ZonedDateTime", "toLocalTime", "()Ljava/time/LocalTime;"),
    (False, "java/time/OffsetDateTime", "toLocalTime", "()Ljava/time/LocalTime;"),
    (False, "java/time/LocalDateTime", "toLocalTime", "()Ljava/time/LocalTime;"),
    (False, "java/time/ZonedDateTime", "toOffsetDateTime", "()Ljava/time/OffsetDateTime;"),
    (False, "java/time/ZonedDateTime", "getZone", "()Ljava/time/ZoneId;"),
    (False, "java/time/ZonedDateTime", "getOffset", "()Ljava/time/ZoneOffset;"),
    (False, "java/time/OffsetDateTime", "getOffset", "()Ljava/time/ZoneOffset;"),
    (False, "java/time/ZoneId", "getId", "()Ljava/lang/String;"),
    (False, "java/time/ZoneOffset", "getId", "()Ljava/lang/String;"),
    (False, "java/time/Instant", "atZone", "(Ljava/time/ZoneId;)Ljava/time/ZonedDateTime;"),
    (False, "java/time/Instant", "atOffset", "(Ljava/time/ZoneOffset;)Ljava/time/OffsetDateTime;"),
    (False, "java/time/LocalDateTime", "atZone", "(Ljava/time/ZoneId;)Ljava/time/ZonedDateTime;"),
    (False, "java/time/LocalDateTime", "atOffset", "(Ljava/time/ZoneOffset;)Ljava/time/OffsetDateTime;"),
    (False, "java/time/ZonedDateTime", "withZoneSameInstant", "(Ljava/time/ZoneId;)Ljava/time/ZonedDateTime;"),
    (False, "java/time/ZonedDateTime", "withZoneSameLocal", "(Ljava/time/ZoneId;)Ljava/time/ZonedDateTime;"),
    *[
        (False, cls, "format", "(Ljava/time/format/DateTimeFormatter;)Ljava/lang/String;")
        for cls in (
            "java/time/ZonedDateTime",
            "java/time/OffsetDateTime",
            "java/time/LocalDateTime",
            "java/time/LocalDate",
            "java/time/LocalTime",
        )
    ],
    (False, "java/time/Instant", "toEpochMilli", "()J"),
    (False, "java/time/Instant", "getEpochSecond", "()J"),
    (False, "java/time/ZonedDateTime", "toEpochSecond", "()J"),
    (False, "java/time/OffsetDateTime", "toEpochSecond", "()J"),
    (False, "java/time/chrono/ChronoZonedDateTime", "toEpochSecond", "()J"),
    (False, "java/time/LocalDate", "toEpochDay", "()J"),
    *[
        (False, cls, m, "()I")
        for cls in (
            "java/time/Instant",
            "java/time/ZonedDateTime",
            "java/time/OffsetDateTime",
            "java/time/LocalDateTime",
            "java/time/LocalDate",
            "java/time/LocalTime",
            "java/time/ZoneOffset",
        )
        for m in (
            "getNano",
            "getYear",
            "getMonthValue",
            "getDayOfMonth",
            "getHour",
            "getMinute",
            "getSecond",
            "getTotalSeconds",
        )
    ],
    (True, "java/time/ZonedDateTime", "ofInstant", "(Ljava/time/Instant;Ljava/time/ZoneId;)Ljava/time/ZonedDateTime;"),
    (True, "java/time/LocalDateTime", "ofInstant", "(Ljava/time/Instant;Ljava/time/ZoneId;)Ljava/time/LocalDateTime;"),
    (True, "java/time/OffsetDateTime", "ofInstant", "(Ljava/time/Instant;Ljava/time/ZoneId;)Ljava/time/OffsetDateTime;"),
    (True, "java/time/LocalDate", "ofInstant", "(Ljava/time/Instant;Ljava/time/ZoneId;)Ljava/time/LocalDate;"),
    (True, "java/time/ZonedDateTime", "parse", "(Ljava/lang/CharSequence;Ljava/time/format/DateTimeFormatter;)Ljava/time/ZonedDateTime;"),
    (True, "java/time/LocalDateTime", "parse", "(Ljava/lang/CharSequence;Ljava/time/format/DateTimeFormatter;)Ljava/time/LocalDateTime;"),
    (True, "java/time/LocalDate", "parse", "(Ljava/lang/CharSequence;Ljava/time/format/DateTimeFormatter;)Ljava/time/LocalDate;"),
    (True, "java/time/LocalDate", "of", "(III)Ljava/time/LocalDate;"),
    (True, "java/time/LocalTime", "of", "(III)Ljava/time/LocalTime;"),
    # Wave 5E: Stream.collect(Supplier, BiConsumer, BiConsumer) & Collectors.collectingAndThen
    (False, "java/util/stream/Stream", "collect", "(Ljava/util/function/Supplier;Ljava/util/function/BiConsumer;Ljava/util/function/BiConsumer;)Ljava/lang/Object;"),
    (True, "java/util/stream/Collectors", "collectingAndThen", "(Ljava/util/stream/Collector;Ljava/util/function/Function;)Ljava/util/stream/Collector;"),
    # Wave 6: Read-only SecureJar metadata, URLDecoder/URLEncoder, Stream.close,
    # Iterator.forEachRemaining, IntStream.distinct/reduce, Duration.parse,
    # LocalDate.atStartOfDay, Observable, Properties.load, Fabric TriState.
    (False, "cpw/mods/jarhandling/SecureJar", "moduleDataProvider", "()Lcpw/mods/jarhandling/SecureJar$ModuleDataProvider;"),
    (False, "cpw/mods/jarhandling/SecureJar", "name", "()Ljava/lang/String;"),
    (False, "cpw/mods/jarhandling/SecureJar", "getPackages", "()Ljava/util/Set;"),
    (False, "cpw/mods/jarhandling/SecureJar", "hasSecurityData", "()Z"),
    (False, "cpw/mods/jarhandling/SecureJar$ModuleDataProvider", "name", "()Ljava/lang/String;"),
    (False, "cpw/mods/jarhandling/SecureJar$ModuleDataProvider", "uri", "()Ljava/net/URI;"),
    (False, "java/util/stream/Stream", "close", "()V"),
    (False, "java/util/stream/BaseStream", "close", "()V"),
    (False, "java/util/stream/IntStream", "close", "()V"),
    (False, "java/util/stream/LongStream", "close", "()V"),
    (False, "java/util/stream/DoubleStream", "close", "()V"),
    (False, "java/util/Iterator", "forEachRemaining", "(Ljava/util/function/Consumer;)V"),
    (False, "java/util/stream/IntStream", "distinct", "()Ljava/util/stream/IntStream;"),
    (False, "java/util/stream/IntStream", "reduce", "(Ljava/util/function/IntBinaryOperator;)Ljava/util/OptionalInt;"),
    (False, "java/util/stream/IntStream", "reduce", "(ILjava/util/function/IntBinaryOperator;)I"),
    (True, "java/time/Duration", "parse", "(Ljava/lang/CharSequence;)Ljava/time/Duration;"),
    (False, "java/time/LocalDate", "atStartOfDay", "()Ljava/time/LocalDateTime;"),
    (False, "java/time/LocalDate", "atStartOfDay", "(Ljava/time/ZoneId;)Ljava/time/ZonedDateTime;"),
    (False, "java/util/Observable", "addObserver", "(Ljava/util/Observer;)V"),
    (False, "java/util/Observable", "deleteObserver", "(Ljava/util/Observer;)V"),
    (False, "java/util/Observable", "deleteObservers", "()V"),
    (False, "java/util/Observable", "setChanged", "()V"),
    (False, "java/util/Observable", "clearChanged", "()V"),
    (False, "java/util/Observable", "notifyObservers", "()V"),
    (False, "java/util/Observable", "notifyObservers", "(Ljava/lang/Object;)V"),
    (False, "java/util/Observable", "countObservers", "()I"),
    (False, "java/util/Observable", "hasChanged", "()Z"),
    (False, "java/util/Properties", "load", "(Ljava/io/InputStream;)V"),
    (False, "java/util/Properties", "load", "(Ljava/io/Reader;)V"),
    (True, "net/fabricmc/fabric/api/util/TriState", "of", "(Z)Lnet/fabricmc/fabric/api/util/TriState;"),
    (True, "net/fabricmc/fabric/api/util/TriState", "of", "(Ljava/lang/Boolean;)Lnet/fabricmc/fabric/api/util/TriState;"),
    (False, "net/fabricmc/fabric/api/util/TriState", "get", "()Z"),
    (False, "net/fabricmc/fabric/api/util/TriState", "orElse", "(Z)Z"),
    (False, "net/fabricmc/fabric/api/util/TriState", "orElseGet", "(Ljava/util/function/BooleanSupplier;)Z"),
    # Wave 7: Kotlin JDK7+ addSuppressed, Gson TypeToken, LongAdder/DoubleAdder,
    # Map.compute, ServiceLoader.forEach, LocalDate.getDayOfWeek.
    (False, "kotlin/internal/PlatformImplementations", "addSuppressed", "(Ljava/lang/Throwable;Ljava/lang/Throwable;)V"),
    (True, "kotlin/ExceptionsKt", "addSuppressed", "(Ljava/lang/Throwable;Ljava/lang/Throwable;)V"),
    (True, "kotlin/ExceptionsKt__ExceptionsKt", "addSuppressed", "(Ljava/lang/Throwable;Ljava/lang/Throwable;)V"),
    (True, "com/google/gson/reflect/TypeToken", "get", "(Ljava/lang/Class;)Lcom/google/gson/reflect/TypeToken;"),
    (True, "com/google/gson/reflect/TypeToken", "get", "(Ljava/lang/reflect/Type;)Lcom/google/gson/reflect/TypeToken;"),
    (False, "com/google/gson/reflect/TypeToken", "getRawType", "()Ljava/lang/Class;"),
    (False, "com/google/gson/reflect/TypeToken", "getType", "()Ljava/lang/reflect/Type;"),
    (True, "com/google/gson/reflect/TypeToken", "getParameterized", "(Ljava/lang/reflect/Type;[Ljava/lang/reflect/Type;)Lcom/google/gson/reflect/TypeToken;"),
    (False, "java/util/concurrent/atomic/LongAdder", "increment", "()V"),
    (False, "java/util/concurrent/atomic/LongAdder", "decrement", "()V"),
    (False, "java/util/concurrent/atomic/LongAdder", "reset", "()V"),
    (False, "java/util/concurrent/atomic/LongAdder", "add", "(J)V"),
    (False, "java/util/concurrent/atomic/LongAdder", "sum", "()J"),
    (False, "java/util/concurrent/atomic/LongAdder", "sumThenReset", "()J"),
    (False, "java/util/concurrent/atomic/LongAdder", "longValue", "()J"),
    (False, "java/util/concurrent/atomic/LongAdder", "intValue", "()I"),
    (False, "java/util/concurrent/atomic/LongAdder", "floatValue", "()F"),
    (False, "java/util/concurrent/atomic/LongAdder", "doubleValue", "()D"),
    (False, "java/util/concurrent/atomic/DoubleAdder", "reset", "()V"),
    (False, "java/util/concurrent/atomic/DoubleAdder", "add", "(D)V"),
    (False, "java/util/concurrent/atomic/DoubleAdder", "sum", "()D"),
    (False, "java/util/concurrent/atomic/DoubleAdder", "sumThenReset", "()D"),
    (False, "java/util/concurrent/atomic/DoubleAdder", "doubleValue", "()D"),
    (False, "java/util/concurrent/atomic/DoubleAdder", "longValue", "()J"),
    (False, "java/util/concurrent/atomic/DoubleAdder", "intValue", "()I"),
    (False, "java/util/concurrent/atomic/DoubleAdder", "floatValue", "()F"),
    *[
        (False, m_owner, "compute", "(Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;")
        for m_owner in (
            "java/util/Map", "java/util/AbstractMap", "java/util/HashMap", "java/util/LinkedHashMap",
            "java/util/TreeMap", "java/util/EnumMap", "java/util/IdentityHashMap",
            "java/util/concurrent/ConcurrentHashMap", "java/util/concurrent/ConcurrentMap",
        )
    ],
    (False, "java/util/ServiceLoader", "forEach", "(Ljava/util/function/Consumer;)V"),
    (False, "java/time/LocalDate", "getDayOfWeek", "()Ljava/time/DayOfWeek;"),
    # Wave 8: pure Throwable wrappers, SimpleEntry, Stream.mapMulti, TemporalAmount, Month,
    # ChronoUnit, java/awt/Point, pure CRC32, Gson.toJson(Type), GsonHelper.parse/fromJson.
    (False, "java/lang/reflect/InvocationTargetException", "getTargetException", "()Ljava/lang/Throwable;"),
    (False, "java/lang/reflect/UndeclaredThrowableException", "getUndeclaredThrowable", "()Ljava/lang/Throwable;"),
    (False, "java/util/AbstractMap$SimpleEntry", "getKey", "()Ljava/lang/Object;"),
    (False, "java/util/AbstractMap$SimpleEntry", "getValue", "()Ljava/lang/Object;"),
    (False, "java/util/AbstractMap$SimpleEntry", "setValue", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    (False, "java/util/AbstractMap$SimpleImmutableEntry", "getKey", "()Ljava/lang/Object;"),
    (False, "java/util/AbstractMap$SimpleImmutableEntry", "getValue", "()Ljava/lang/Object;"),
    (False, "java/util/AbstractMap$SimpleImmutableEntry", "setValue", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    (False, "java/util/stream/Stream", "mapMulti", "(Ljava/util/function/BiConsumer;)Ljava/util/stream/Stream;"),
    *[
        (False, ta_cls, "getUnits", "()Ljava/util/List;")
        for ta_cls in ("java/time/temporal/TemporalAmount", "java/time/Duration", "java/time/Period")
    ],
    *[
        (False, ta_cls, "get", "(Ljava/time/temporal/TemporalUnit;)J")
        for ta_cls in ("java/time/temporal/TemporalAmount", "java/time/Duration", "java/time/Period")
    ],
    (False, "java/time/Month", "getValue", "()I"),
    (False, "java/time/Month", "ordinal", "()I"),
    (False, "java/time/Month", "name", "()Ljava/lang/String;"),
    (False, "java/time/Month", "toString", "()Ljava/lang/String;"),
    (True, "java/time/Month", "of", "(I)Ljava/time/Month;"),
    (True, "java/time/Month", "values", "()[Ljava/time/Month;"),
    (True, "java/time/Month", "valueOf", "(Ljava/lang/String;)Ljava/time/Month;"),
    (False, "java/time/temporal/ChronoUnit", "ordinal", "()I"),
    (False, "java/time/temporal/ChronoUnit", "name", "()Ljava/lang/String;"),
    (False, "java/time/temporal/ChronoUnit", "toString", "()Ljava/lang/String;"),
    (False, "java/time/temporal/ChronoUnit", "getDuration", "()Ljava/time/Duration;"),
    (False, "java/time/temporal/TemporalUnit", "getDuration", "()Ljava/time/Duration;"),
    (True, "java/time/temporal/ChronoUnit", "values", "()[Ljava/time/temporal/ChronoUnit;"),
    (True, "java/time/temporal/ChronoUnit", "valueOf", "(Ljava/lang/String;)Ljava/time/temporal/ChronoUnit;"),
    (False, "java/time/temporal/ChronoUnit", "isDateBased", "()Z"),
    (False, "java/time/temporal/TemporalUnit", "isDateBased", "()Z"),
    (False, "java/time/temporal/ChronoUnit", "isTimeBased", "()Z"),
    (False, "java/time/temporal/TemporalUnit", "isTimeBased", "()Z"),
    (False, "java/awt/Point", "getX", "()D"),
    (False, "java/awt/Point", "getY", "()D"),
    (False, "java/awt/Point", "move", "(II)V"),
    (False, "java/awt/Point", "translate", "(II)V"),
    (False, "java/awt/Point", "setLocation", "(II)V"),
    (False, "java/awt/Point", "setLocation", "(Ljava/awt/Point;)V"),
    (False, "java/util/zip/CRC32", "update", "(I)V"),
    (False, "java/util/zip/CRC32", "update", "([B)V"),
    (False, "java/util/zip/CRC32", "update", "([BII)V"),
    (False, "java/util/zip/CRC32", "getValue", "()J"),
    (False, "java/util/zip/CRC32", "reset", "()V"),
    (False, "java/util/zip/Checksum", "update", "(I)V"),
    (False, "java/util/zip/Checksum", "update", "([B)V"),
    (False, "java/util/zip/Checksum", "update", "([BII)V"),
    (False, "java/util/zip/Checksum", "getValue", "()J"),
    (False, "java/util/zip/Checksum", "reset", "()V"),
    (False, "com/google/gson/Gson", "toJson", "(Ljava/lang/Object;Ljava/lang/reflect/Type;)Ljava/lang/String;"),
    (True, "net/minecraft/util/GsonHelper", "parse", "(Ljava/io/Reader;)Lcom/google/gson/JsonObject;"),
    (True, "net/minecraft/util/GsonHelper", "parse", "(Ljava/lang/String;)Lcom/google/gson/JsonObject;"),
    (True, "net/minecraft/util/GsonHelper", "fromJson", "(Lcom/google/gson/Gson;Ljava/io/Reader;Ljava/lang/Class;)Ljava/lang/Object;"),
    (True, "net/minecraft/util/GsonHelper", "fromJson", "(Lcom/google/gson/Gson;Ljava/lang/String;Ljava/lang/Class;)Ljava/lang/Object;"),
})

NON_REFLECTIVE_CLASS_METHODS: frozenset[tuple[bool, str, str, str]] = frozenset({
    (False, "java/lang/Class", "isAnnotationPresent", "(Ljava/lang/Class;)Z"),
    (False, "java/lang/Class", "getAnnotation", "(Ljava/lang/Class;)Ljava/lang/annotation/Annotation;"),
    (False, "java/lang/Class", "getDeclaredAnnotation", "(Ljava/lang/Class;)Ljava/lang/annotation/Annotation;"),
    (False, "java/lang/Class", "getAnnotationsByType", "(Ljava/lang/Class;)[Ljava/lang/annotation/Annotation;"),
    (False, "java/lang/Class", "getDeclaredAnnotationsByType", "(Ljava/lang/Class;)[Ljava/lang/annotation/Annotation;"),
    (False, "java/lang/Class", "getName", "()Ljava/lang/String;"),
    (False, "java/lang/Class", "getSimpleName", "()Ljava/lang/String;"),
    (False, "java/lang/Class", "getCanonicalName", "()Ljava/lang/String;"),
    (False, "java/lang/Class", "getTypeName", "()Ljava/lang/String;"),
    (False, "java/lang/Class", "getPackageName", "()Ljava/lang/String;"),
    (False, "java/lang/Class", "getPackage", "()Ljava/lang/Package;"),
    (False, "java/lang/Class", "getResourceAsStream", "(Ljava/lang/String;)Ljava/io/InputStream;"),
    (False, "java/lang/ClassLoader", "getResourceAsStream", "(Ljava/lang/String;)Ljava/io/InputStream;"),
    (False, "java/lang/Package", "getName", "()Ljava/lang/String;"),
    (False, "java/lang/Class", "getClassLoader", "()Ljava/lang/ClassLoader;"),
    (False, "java/lang/Class", "getModifiers", "()I"),
    (False, "java/lang/Class", "isInstance", "(Ljava/lang/Object;)Z"),
    (False, "java/lang/Class", "cast", "(Ljava/lang/Object;)Ljava/lang/Object;"),
    (False, "java/lang/Class", "isAssignableFrom", "(Ljava/lang/Class;)Z"),
    (False, "java/lang/Class", "isEnum", "()Z"),
    (False, "java/lang/Class", "isPrimitive", "()Z"),
    (False, "java/lang/Class", "isArray", "()Z"),
    (False, "java/lang/Class", "isInterface", "()Z"),
    (False, "java/lang/Class", "isRecord", "()Z"),
    (False, "java/lang/Class", "isAnonymousClass", "()Z"),
    (False, "java/lang/Class", "isLocalClass", "()Z"),
    (False, "java/lang/Class", "isMemberClass", "()Z"),
    (False, "java/lang/Class", "isSynthetic", "()Z"),
    (False, "java/lang/Class", "isAnnotation", "()Z"),
    (False, "java/lang/Class", "getDeclaringClass", "()Ljava/lang/Class;"),
    (False, "java/lang/Class", "getEnclosingClass", "()Ljava/lang/Class;"),
    (False, "java/lang/Class", "getEnumConstants", "()[Ljava/lang/Object;"),
    (False, "java/lang/Class", "getComponentType", "()Ljava/lang/Class;"),
    (False, "java/lang/Class", "getSuperclass", "()Ljava/lang/Class;"),
    (False, "java/lang/Class", "getInterfaces", "()[Ljava/lang/Class;"),
    (False, "java/lang/Class", "desiredAssertionStatus", "()Z"),
    (False, "java/lang/Class", "asSubclass", "(Ljava/lang/Class;)Ljava/lang/Class;"),
    (False, "java/lang/Class", "toString", "()Ljava/lang/String;"),
    (False, "java/lang/Class", "equals", "(Ljava/lang/Object;)Z"),
    (False, "java/lang/Class", "hashCode", "()I"),
    (False, "java/lang/Class", "getClass", "()Ljava/lang/Class;"),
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


_SAFE_GRANULAR_SYSTEM_METHODS: frozenset[str] = frozenset({
    "arraycopy",
    "identityHashCode",
    "currentTimeMillis",
    "nanoTime",
    "lineSeparator",
    "getProperty",
})
_SAFE_GRANULAR_RUNTIME_METHODS: frozenset[tuple[bool, str, str]] = frozenset({
    (True, "getRuntime", "()Ljava/lang/Runtime;"),
    (False, "availableProcessors", "()I"),
    (False, "maxMemory", "()J"),
    (False, "totalMemory", "()J"),
    (False, "freeMemory", "()J"),
})
_SAFE_GRANULAR_PATH_METHODS: frozenset[tuple[bool, str, str, str]] = frozenset({
    (True, "java/nio/file/Path", "of", "(Ljava/lang/String;[Ljava/lang/String;)Ljava/nio/file/Path;"),
    (True, "java/nio/file/Paths", "get", "(Ljava/lang/String;[Ljava/lang/String;)Ljava/nio/file/Path;"),
    (False, "java/nio/file/Path", "resolve", "(Ljava/lang/String;)Ljava/nio/file/Path;"),
    (False, "java/nio/file/Path", "resolve", "(Ljava/nio/file/Path;)Ljava/nio/file/Path;"),
    (False, "java/nio/file/Path", "resolveSibling", "(Ljava/lang/String;)Ljava/nio/file/Path;"),
    (False, "java/nio/file/Path", "resolveSibling", "(Ljava/nio/file/Path;)Ljava/nio/file/Path;"),
    (False, "java/nio/file/Path", "getParent", "()Ljava/nio/file/Path;"),
    (False, "java/nio/file/Path", "getFileName", "()Ljava/nio/file/Path;"),
    (False, "java/nio/file/Path", "getRoot", "()Ljava/nio/file/Path;"),
    (False, "java/nio/file/Path", "normalize", "()Ljava/nio/file/Path;"),
    (False, "java/nio/file/Path", "toAbsolutePath", "()Ljava/nio/file/Path;"),
    (False, "java/nio/file/Path", "relativize", "(Ljava/nio/file/Path;)Ljava/nio/file/Path;"),
    (False, "java/nio/file/Path", "startsWith", "(Ljava/lang/String;)Z"),
    (False, "java/nio/file/Path", "startsWith", "(Ljava/nio/file/Path;)Z"),
    (False, "java/nio/file/Path", "endsWith", "(Ljava/lang/String;)Z"),
    (False, "java/nio/file/Path", "endsWith", "(Ljava/nio/file/Path;)Z"),
    (False, "java/nio/file/Path", "isAbsolute", "()Z"),
    (False, "java/nio/file/Path", "getNameCount", "()I"),
    (False, "java/nio/file/Path", "getName", "(I)Ljava/nio/file/Path;"),
    (False, "java/nio/file/Path", "subpath", "(II)Ljava/nio/file/Path;"),
    (False, "java/nio/file/Path", "compareTo", "(Ljava/nio/file/Path;)I"),
    (False, "java/nio/file/Path", "compareTo", "(Ljava/lang/Object;)I"),
    (False, "java/nio/file/Path", "toString", "()Ljava/lang/String;"),
    (False, "java/nio/file/Path", "equals", "(Ljava/lang/Object;)Z"),
    (False, "java/nio/file/Path", "hashCode", "()I"),
})
_SAFE_GRANULAR_REFLECT_ARRAY_METHODS: frozenset[str] = frozenset({
    "newInstance",
    "getLength",
    "get",
    "getBoolean",
    "getByte",
    "getChar",
    "getShort",
    "getInt",
    "getLong",
    "getFloat",
    "getDouble",
    "set",
    "setBoolean",
    "setByte",
    "setChar",
    "setShort",
    "setInt",
    "setLong",
    "setFloat",
    "setDouble",
})
_SAFE_GRANULAR_REFLECT_MODIFIER_METHODS: frozenset[str] = frozenset({
    "isPublic",
    "isPrivate",
    "isProtected",
    "isStatic",
    "isFinal",
    "isSynchronized",
    "isVolatile",
    "isTransient",
    "isNative",
    "isInterface",
    "isAbstract",
    "isStrict",
})
_SAFE_PURE_IN_MEMORY_IO_OWNERS: frozenset[str] = frozenset({
    "java/io/ByteArrayInputStream",
    "java/io/ByteArrayOutputStream",
    "java/io/DataInputStream",
    "java/io/DataOutputStream",
    "java/io/DataInput",
    "java/io/DataOutput",
    "java/io/StringWriter",
    "java/io/StringReader",
    "java/io/InputStream",
    "java/io/OutputStream",
    "java/io/Reader",
    "java/io/Writer",
    "java/io/BufferedReader",
    "java/io/BufferedWriter",
    "java/io/InputStreamReader",
    "java/io/OutputStreamWriter",
    "java/io/BufferedInputStream",
    "java/io/BufferedOutputStream",
    "java/io/FilterInputStream",
    "java/io/FilterOutputStream",
    "java/io/PrintWriter",
    "java/io/PrintStream",
    "java/io/Serializable",
    "java/io/Externalizable",
    "java/io/Closeable",
    "java/io/Flushable",
    "java/io/IOException",
    "java/io/EOFException",
    "java/io/FileNotFoundException",
    "java/io/UncheckedIOException",
    "java/io/UTFDataFormatException",
    "java/io/UnsupportedEncodingException",
    "java/io/NotSerializableException",
    "java/io/InvalidObjectException",
    "java/io/ObjectStreamException",
    "java/io/InterruptedIOException",
    "java/io/CharConversionException",
    "java/io/SyncFailedException",
    "java/nio/charset/CharacterCodingException",
    "java/nio/charset/MalformedInputException",
    "java/nio/charset/UnmappableCharacterException",
    "java/nio/channels/ClosedChannelException",
    "java/nio/channels/ClosedByInterruptException",
    "java/nio/channels/AsynchronousCloseException",
    "java/net/MalformedURLException",
    "java/net/SocketTimeoutException",
    "java/net/SocketException",
    "java/net/ConnectException",
    "java/net/UnknownHostException",
    "java/sql/SQLException",
    "java/sql/SQLFeatureNotSupportedException",
    "java/lang/reflect/InvocationTargetException",
    "java/lang/reflect/UndeclaredThrowableException",
})
_SAFE_PURE_NIO_OWNERS: frozenset[str] = frozenset({
    "java/nio/ByteBuffer",
    "java/nio/Buffer",
    "java/nio/ByteOrder",
    "java/nio/CharBuffer",
    "java/nio/IntBuffer",
    "java/nio/LongBuffer",
    "java/nio/FloatBuffer",
    "java/nio/DoubleBuffer",
    "java/nio/ShortBuffer",
    "java/nio/charset/StandardCharsets",
    "java/nio/charset/Charset",
})
_SAFE_PURE_JDK_LEAF_OWNERS: frozenset[str] = frozenset({
    "java/util/UUID",
    "java/util/Base64",
    "java/util/Base64$Encoder",
    "java/util/Base64$Decoder",
    "java/util/regex/Pattern",
    "java/util/regex/Matcher",
    "java/util/BitSet",
    "java/util/StringJoiner",
    "java/util/OptionalInt",
    "java/util/OptionalLong",
    "java/util/OptionalDouble",
    "java/util/Calendar",
    "java/util/GregorianCalendar",
    "java/util/TimeZone",
    "java/util/Queue",
    "java/util/Deque",
    "java/util/ArrayDeque",
    "java/util/TreeSet",
    "java/util/TreeMap",
    "java/util/EnumMap",
    "java/util/IdentityHashMap",
    "java/util/SortedSet",
    "java/util/NavigableSet",
    "java/util/SortedMap",
    "java/util/NavigableMap",
    "java/util/Locale",
    "java/util/Comparator",
    "java/util/Objects",
    "java/util/Arrays",
    "java/util/Collections",
    "java/util/concurrent/atomic/AtomicInteger",
    "java/util/concurrent/atomic/AtomicLong",
    "java/util/concurrent/atomic/AtomicBoolean",
    "java/util/concurrent/atomic/AtomicReference",
    "java/math/BigInteger",
    "java/math/BigDecimal",
    "java/math/RoundingMode",
    "java/lang/StrictMath",
    "java/lang/Number",
    "java/lang/Character",
    "java/lang/Byte",
    "java/lang/Short",
    "java/lang/Integer",
    "java/lang/Long",
    "java/lang/Float",
    "java/lang/Double",
    "java/lang/Boolean",
    "java/lang/String",
    "java/lang/CharSequence",
    "java/lang/StringBuffer",
    "java/lang/Comparable",
    "java/lang/Appendable",
    "java/lang/AutoCloseable",
}) | _SAFE_PURE_IN_MEMORY_IO_OWNERS | _SAFE_PURE_NIO_OWNERS


_SAFE_GRANULAR_URI_METHODS: frozenset[tuple[bool, str, str, str]] = frozenset({
    (True, "java/net/URI", "create", "(Ljava/lang/String;)Ljava/net/URI;"),
    (False, "java/net/URI", "getScheme", "()Ljava/lang/String;"),
    (False, "java/net/URI", "getHost", "()Ljava/lang/String;"),
    (False, "java/net/URI", "getPort", "()I"),
    (False, "java/net/URI", "getPath", "()Ljava/lang/String;"),
    (False, "java/net/URI", "getRawPath", "()Ljava/lang/String;"),
    (False, "java/net/URI", "getQuery", "()Ljava/lang/String;"),
    (False, "java/net/URI", "getRawQuery", "()Ljava/lang/String;"),
    (False, "java/net/URI", "getFragment", "()Ljava/lang/String;"),
    (False, "java/net/URI", "getSchemeSpecificPart", "()Ljava/lang/String;"),
    (False, "java/net/URI", "getAuthority", "()Ljava/lang/String;"),
    (False, "java/net/URI", "isAbsolute", "()Z"),
    (False, "java/net/URI", "isOpaque", "()Z"),
    (False, "java/net/URI", "normalize", "()Ljava/net/URI;"),
    (False, "java/net/URI", "toASCIIString", "()Ljava/lang/String;"),
    (False, "java/net/URI", "resolve", "(Ljava/lang/String;)Ljava/net/URI;"),
    (False, "java/net/URI", "resolve", "(Ljava/net/URI;)Ljava/net/URI;"),
    (False, "java/net/URI", "relativize", "(Ljava/net/URI;)Ljava/net/URI;"),
    (False, "java/net/URI", "compareTo", "(Ljava/net/URI;)I"),
    (False, "java/net/URI", "compareTo", "(Ljava/lang/Object;)I"),
    (False, "java/net/URI", "toString", "()Ljava/lang/String;"),
    (False, "java/net/URI", "equals", "(Ljava/lang/Object;)Z"),
    (False, "java/net/URI", "hashCode", "()I"),
})

_SAFE_GRANULAR_ASM_TYPE_METHODS: frozenset[tuple[bool, str, str, str]] = frozenset({
    (True, "org/objectweb/asm/Type", "getType", "(Ljava/lang/Class;)Lorg/objectweb/asm/Type;"),
    (True, "org/objectweb/asm/Type", "getType", "(Ljava/lang/String;)Lorg/objectweb/asm/Type;"),
    (True, "org/objectweb/asm/Type", "getObjectType", "(Ljava/lang/String;)Lorg/objectweb/asm/Type;"),
    (True, "org/objectweb/asm/Type", "getInternalName", "(Ljava/lang/Class;)Ljava/lang/String;"),
    (True, "org/objectweb/asm/Type", "getDescriptor", "(Ljava/lang/Class;)Ljava/lang/String;"),
    (False, "org/objectweb/asm/Type", "getInternalName", "()Ljava/lang/String;"),
    (False, "org/objectweb/asm/Type", "getDescriptor", "()Ljava/lang/String;"),
    (False, "org/objectweb/asm/Type", "getClassName", "()Ljava/lang/String;"),
    (False, "org/objectweb/asm/Type", "getSort", "()I"),
    (False, "org/objectweb/asm/Type", "getSize", "()I"),
    (False, "org/objectweb/asm/Type", "getDimensions", "()I"),
    (False, "org/objectweb/asm/Type", "getElementType", "()Lorg/objectweb/asm/Type;"),
    (True, "org/objectweb/asm/Type", "getReturnType", "(Ljava/lang/String;)Lorg/objectweb/asm/Type;"),
    (False, "org/objectweb/asm/Type", "getReturnType", "()Lorg/objectweb/asm/Type;"),
    (True, "org/objectweb/asm/Type", "getArgumentTypes", "(Ljava/lang/String;)[Lorg/objectweb/asm/Type;"),
    (False, "org/objectweb/asm/Type", "getArgumentTypes", "()[Lorg/objectweb/asm/Type;"),
    (True, "org/objectweb/asm/Type", "getMethodDescriptor", "(Lorg/objectweb/asm/Type;[Lorg/objectweb/asm/Type;)Ljava/lang/String;"),
    (False, "org/objectweb/asm/Type", "toString", "()Ljava/lang/String;"),
    (False, "org/objectweb/asm/Type", "equals", "(Ljava/lang/Object;)Z"),
    (False, "org/objectweb/asm/Type", "hashCode", "()I"),
})

_SAFE_GRANULAR_CONSTRUCTIBLE_OWNERS: frozenset[str] = frozenset({
    "java/net/URI",
    "java/net/URISyntaxException",
    "org/objectweb/asm/Type",
})


def _canon_shaded_guava(owner: str) -> str:
    """Canonicalize SpongePowered-shaded Guava & MixinExtras-shaded ArrayUtils without touching `org/spongepowered/asm/*`."""
    if owner == "com/llamalad7/mixinextras/lib/apache/commons/ArrayUtils":
        return "org/apache/commons/lang3/ArrayUtils"
    if owner.startswith("org/spongepowered/include/com/google/common/"):
        return owner[len("org/spongepowered/include/") :]
    return owner


def _canon_shaded_guava_desc(desc: str) -> str:
    if "Lorg/spongepowered/include/com/google/common/" in desc:
        return desc.replace("Lorg/spongepowered/include/com/google/common/", "Lcom/google/common/")
    return desc


_SAFE_GRANULAR_URL_CODEC_METHODS: frozenset[tuple[bool, str, str, str]] = frozenset({
    (True, "java/net/URLDecoder", "decode", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"),
    (True, "java/net/URLDecoder", "decode", "(Ljava/lang/String;Ljava/nio/charset/Charset;)Ljava/lang/String;"),
    (True, "java/net/URLEncoder", "encode", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"),
    (True, "java/net/URLEncoder", "encode", "(Ljava/lang/String;Ljava/nio/charset/Charset;)Ljava/lang/String;"),
})


def _is_safe_granular_call(is_static: bool, owner: str, name: str, desc: str) -> bool:
    """Granular safe pure-JDK calls on otherwise security-bounded owners (Slice 1 + Wave 4/5/6 parity)."""
    if (is_static, owner, name, desc) in NON_REFLECTIVE_CLASS_METHODS:
        return True
    if (is_static, owner, name, desc) in _SAFE_GRANULAR_URI_METHODS:
        return True
    if (is_static, owner, name, desc) in _SAFE_GRANULAR_URL_CODEC_METHODS:
        return True
    if (is_static, owner, name, desc) in _SAFE_GRANULAR_ASM_TYPE_METHODS:
        return True
    if owner == "java/net/URISyntaxException" and not is_static and (name, desc) in _THROWABLE_INSTANCE_METHODS:
        return True
    if owner == "java/lang/System" and is_static and name in _SAFE_GRANULAR_SYSTEM_METHODS:
        return True
    if owner == "java/lang/Runtime" and (is_static, name, desc) in _SAFE_GRANULAR_RUNTIME_METHODS:
        return True
    if (is_static, owner, name, desc) in _SAFE_GRANULAR_PATH_METHODS:
        return True
    if owner == "java/lang/reflect/Array" and is_static and name in _SAFE_GRANULAR_REFLECT_ARRAY_METHODS:
        return True
    if owner == "java/lang/reflect/Modifier" and is_static and name in _SAFE_GRANULAR_REFLECT_MODIFIER_METHODS:
        return True
    if owner in _SAFE_PURE_IN_MEMORY_IO_OWNERS or owner in _SAFE_PURE_NIO_OWNERS:
        return True
    return False


def _is_safe_granular_owner(owner: str) -> bool:
    """Owners exempt from broad package-level `io_net_process`/`reflection` blocks (pure in-memory leaves)."""
    return (
        owner in _SAFE_PURE_IN_MEMORY_IO_OWNERS
        or owner in _SAFE_PURE_NIO_OWNERS
        or owner == "java/lang/reflect/Type"
    )


def _is_safe_type_check_target(base: str) -> bool:
    """1:1 mirror of `is_safe_type_check_target` in `bytecode_subset_vm.rs`."""
    return (
        base
        in (
            "java/lang/Class",
            "java/lang/ClassLoader",
            "java/lang/Package",
            "java/lang/reflect/Type",
            "java/nio/file/Path",
            "java/net/URI",
            "java/net/URISyntaxException",
            "org/objectweb/asm/Type",
        )
        or _is_safe_granular_owner(base)
    )


def _is_pure_jdk_intrinsic(is_static: bool, owner: str, name: str, desc: str) -> bool:
    owner = _canon_shaded_guava(owner)
    desc = _canon_shaded_guava_desc(desc)
    if (is_static, owner, name, desc) in PURE_JDK_INTRINSICS:
        return True
    if _is_safe_granular_call(is_static, owner, name, desc):
        return True
    if owner in _SAFE_PURE_JDK_LEAF_OWNERS:
        # Never allow Object wait/notify/finalize even if inherited
        if name in ("wait", "notify", "notifyAll", "finalize"):
            return False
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
        # 1:1 mirror of `RuntimeStdOp::LoggerLogN(2..=12)` & `LoggerIsEnabledArg`
        if owner in ("org/slf4j/Logger", "org/apache/logging/log4j/Logger"):
            if name in ("isDebugEnabled", "isTraceEnabled", "isInfoEnabled", "isWarnEnabled", "isErrorEnabled", "isFatalEnabled", "isEnabled") and desc in (
                "(Lorg/slf4j/Marker;)Z",
                "(Lorg/apache/logging/log4j/Marker;)Z",
                "(Lorg/apache/logging/log4j/Level;)Z",
            ):
                return True
            if name in ("trace", "debug", "info", "warn", "error", "fatal", "log") and desc.startswith("(") and desc.endswith(")V"):
                params = desc[1:-2]
                count = 1  # receiver
                i = 0
                ok = True
                while i < len(params):
                    ch = params[i]
                    if ch == "[":
                        i += 1
                        continue
                    if ch == "L":
                        semi = params.find(";", i + 1)
                        if semi < 0:
                            ok = False
                            break
                        count += 1
                        i = semi + 1
                    elif ch in "ZBCSIF":
                        count += 1
                        i += 1
                    else:
                        ok = False
                        break
                if ok and 2 <= count <= 12:
                    return True
        if (
            _classify_symbol_security(owner) is None
            and owner.startswith((
                "java/util/",
                "java/lang/",
                "java/time/",
                "java/text/",
                "com/google/common/",
                "com/mojang/serialization/",
            ))
            and (name, desc)
            in (
                ("equals", "(Ljava/lang/Object;)Z"),
                ("hashCode", "()I"),
                ("toString", "()Ljava/lang/String;"),
                ("getClass", "()Ljava/lang/Class;"),
            )
        ):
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
    ("java/lang/Boolean", "TYPE", "Ljava/lang/Class;"),
    ("java/lang/Byte", "TYPE", "Ljava/lang/Class;"),
    ("java/lang/Short", "TYPE", "Ljava/lang/Class;"),
    ("java/lang/Character", "TYPE", "Ljava/lang/Class;"),
    ("java/lang/Integer", "TYPE", "Ljava/lang/Class;"),
    ("java/lang/Long", "TYPE", "Ljava/lang/Class;"),
    ("java/lang/Float", "TYPE", "Ljava/lang/Class;"),
    ("java/lang/Double", "TYPE", "Ljava/lang/Class;"),
    ("java/lang/Void", "TYPE", "Ljava/lang/Class;"),
    ("java/lang/System", "out", "Ljava/io/PrintStream;"),
    ("java/lang/System", "err", "Ljava/io/PrintStream;"),
    ("java/util/Locale", "ROOT", "Ljava/util/Locale;"),
    ("java/util/Locale", "US", "Ljava/util/Locale;"),
    ("java/util/Locale", "ENGLISH", "Ljava/util/Locale;"),
    ("java/util/Locale", "UK", "Ljava/util/Locale;"),
    ("java/util/Locale", "CANADA", "Ljava/util/Locale;"),
    ("java/util/Locale", "GERMAN", "Ljava/util/Locale;"),
    ("java/util/Locale", "FRENCH", "Ljava/util/Locale;"),
    ("java/util/Locale", "JAPANESE", "Ljava/util/Locale;"),
    ("java/util/Locale", "CHINESE", "Ljava/util/Locale;"),
    ("java/nio/charset/StandardCharsets", "UTF_8", "Ljava/nio/charset/Charset;"),
    ("java/nio/charset/StandardCharsets", "US_ASCII", "Ljava/nio/charset/Charset;"),
    ("java/nio/charset/StandardCharsets", "ISO_8859_1", "Ljava/nio/charset/Charset;"),
    ("java/nio/charset/StandardCharsets", "UTF_16", "Ljava/nio/charset/Charset;"),
    ("java/nio/charset/StandardCharsets", "UTF_16BE", "Ljava/nio/charset/Charset;"),
    ("java/nio/charset/StandardCharsets", "UTF_16LE", "Ljava/nio/charset/Charset;"),
    ("java/nio/ByteOrder", "BIG_ENDIAN", "Ljava/nio/ByteOrder;"),
    ("java/nio/ByteOrder", "LITTLE_ENDIAN", "Ljava/nio/ByteOrder;"),
    ("java/math/BigInteger", "ZERO", "Ljava/math/BigInteger;"),
    ("java/math/BigInteger", "ONE", "Ljava/math/BigInteger;"),
    ("java/math/BigInteger", "TWO", "Ljava/math/BigInteger;"),
    ("java/math/BigInteger", "TEN", "Ljava/math/BigInteger;"),
    ("java/math/BigDecimal", "ZERO", "Ljava/math/BigDecimal;"),
    ("java/math/BigDecimal", "ONE", "Ljava/math/BigDecimal;"),
    ("java/math/BigDecimal", "TEN", "Ljava/math/BigDecimal;"),
    ("java/util/Comparator", "naturalOrder", "Ljava/util/Comparator;"),
    ("java/lang/String", "CASE_INSENSITIVE_ORDER", "Ljava/util/Comparator;"),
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
    *[
        ("org/slf4j/event/Level", lvl, "Lorg/slf4j/event/Level;")
        for lvl in ("ERROR", "WARN", "INFO", "DEBUG", "TRACE")
    ],
    *[
        ("java/util/logging/Level", lvl, "Ljava/util/logging/Level;")
        for lvl in ("SEVERE", "WARNING", "INFO", "CONFIG", "FINE", "FINER", "FINEST", "ALL", "OFF")
    ],
    ("net/minecraft/Util", "NIL_UUID", "Ljava/util/UUID;"),
    ("net/minecraft/Util", "timeSource", "Ljava/util/function/LongSupplier;"),
    ("net/minecraft/Util", "timeSource", "Lnet/minecraft/util/TimeSource$NanoTimeSource;"),
    ("java/math/MathContext", "UNLIMITED", "Ljava/math/MathContext;"),
    ("java/math/MathContext", "DECIMAL32", "Ljava/math/MathContext;"),
    ("java/math/MathContext", "DECIMAL64", "Ljava/math/MathContext;"),
    ("java/math/MathContext", "DECIMAL128", "Ljava/math/MathContext;"),
    *[
        ("java/math/RoundingMode", rm, "Ljava/math/RoundingMode;")
        for rm in ("UP", "DOWN", "CEILING", "FLOOR", "HALF_UP", "HALF_DOWN", "HALF_EVEN", "UNNECESSARY")
    ],
    *[
        ("java/util/stream/Collector$Characteristics", ch, "Ljava/util/stream/Collector$Characteristics;")
        for ch in ("CONCURRENT", "UNORDERED", "IDENTITY_FINISH")
    ],
    *[
        ("java/util/Calendar", fld, "I")
        for fld in (
            "ERA", "YEAR", "MONTH", "WEEK_OF_YEAR", "WEEK_OF_MONTH", "DATE",
            "DAY_OF_MONTH", "DAY_OF_YEAR", "DAY_OF_WEEK", "DAY_OF_WEEK_IN_MONTH",
            "AM_PM", "HOUR", "HOUR_OF_DAY", "MINUTE", "SECOND", "MILLISECOND",
            "JANUARY", "FEBRUARY", "MARCH", "APRIL", "MAY", "JUNE",
            "JULY", "AUGUST", "SEPTEMBER", "OCTOBER", "NOVEMBER", "DECEMBER",
            "SUNDAY", "MONDAY", "TUESDAY", "WEDNESDAY", "THURSDAY", "FRIDAY", "SATURDAY",
        )
    ],
    ("java/time/Duration", "ZERO", "Ljava/time/Duration;"),
    *[
        ("java/util/concurrent/TimeUnit", unit, "Ljava/util/concurrent/TimeUnit;")
        for unit in ("NANOSECONDS", "MICROSECONDS", "MILLISECONDS", "SECONDS", "MINUTES", "HOURS", "DAYS")
    ],
    *[
        ("java/lang/StackWalker$Option", opt, "Ljava/lang/StackWalker$Option;")
        for opt in ("RETAIN_CLASS_REFERENCE", "SHOW_REFLECT_FRAMES", "SHOW_HIDDEN_FRAMES")
    ],
    *[
        ("java/awt/Color", name, "Ljava/awt/Color;")
        for name in (
            "WHITE", "white", "LIGHT_GRAY", "lightGray", "GRAY", "gray",
            "DARK_GRAY", "darkGray", "BLACK", "black", "RED", "red",
            "PINK", "pink", "ORANGE", "orange", "YELLOW", "yellow",
            "GREEN", "green", "MAGENTA", "magenta", "CYAN", "cyan", "BLUE", "blue",
        )
    ],
    *[
        ("java/nio/charset/CodingErrorAction", act, "Ljava/nio/charset/CodingErrorAction;")
        for act in ("IGNORE", "REPLACE", "REPORT")
    ],
    *[
        ("com/mojang/serialization/Codec", c, "Lcom/mojang/serialization/Codec;")
        for c in ("BOOL", "BYTE", "SHORT", "INT", "LONG", "FLOAT", "DOUBLE", "STRING", "BYTE_BUFFER", "INT_STREAM", "LONG_STREAM")
    ],
    *[
        ("org/objectweb/asm/Type", t, "Lorg/objectweb/asm/Type;")
        for t in (
            "VOID_TYPE", "BOOLEAN_TYPE", "CHAR_TYPE", "BYTE_TYPE", "SHORT_TYPE",
            "INT_TYPE", "FLOAT_TYPE", "LONG_TYPE", "DOUBLE_TYPE",
        )
    ],
    *[
        ("java/time/format/DateTimeFormatter", fmt, "Ljava/time/format/DateTimeFormatter;")
        for fmt in (
            "ISO_LOCAL_DATE", "ISO_OFFSET_DATE", "ISO_DATE",
            "ISO_LOCAL_TIME", "ISO_OFFSET_TIME", "ISO_TIME",
            "ISO_LOCAL_DATE_TIME", "ISO_OFFSET_DATE_TIME", "ISO_ZONED_DATE_TIME",
            "ISO_DATE_TIME", "ISO_ORDINAL_DATE", "ISO_WEEK_DATE",
            "ISO_INSTANT", "BASIC_ISO_DATE", "RFC_1123_DATE_TIME",
        )
    ],
    ("java/time/ZoneOffset", "UTC", "Ljava/time/ZoneOffset;"),
    ("java/time/Instant", "EPOCH", "Ljava/time/Instant;"),
    ("net/fabricmc/fabric/api/util/TriState", "FALSE", "Lnet/fabricmc/fabric/api/util/TriState;"),
    ("net/fabricmc/fabric/api/util/TriState", "TRUE", "Lnet/fabricmc/fabric/api/util/TriState;"),
    ("net/fabricmc/fabric/api/util/TriState", "DEFAULT", "Lnet/fabricmc/fabric/api/util/TriState;"),
    *[
        ("java/time/Month", m, "Ljava/time/Month;")
        for m in (
            "JANUARY", "FEBRUARY", "MARCH", "APRIL", "MAY", "JUNE",
            "JULY", "AUGUST", "SEPTEMBER", "OCTOBER", "NOVEMBER", "DECEMBER",
        )
    ],
    *[
        ("java/time/temporal/ChronoUnit", u, "Ljava/time/temporal/ChronoUnit;")
        for u in (
            "NANOS", "MICROS", "MILLIS", "SECONDS", "MINUTES", "HOURS", "HALF_DAYS",
            "DAYS", "WEEKS", "MONTHS", "YEARS", "DECADES", "CENTURIES", "MILLENNIA",
            "ERAS", "FOREVER",
        )
    ],
})

VALID_SHIM_BACKINGS: frozenset[str] = frozenset({
    "backed_core",
    "generated_pure",
    "bytecode_verified_pure",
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


def _vm_source_text(vm_source: Path) -> str:
    """Read the VM as one logical module, not as one file.

    `decode_insn`, the host class families and the operand widths may sit in a
    `bytecode_subset_vm/**/*.rs` submodule or an `include!` sibling, so a raw
    single-file read would silently empty the Tier-2 contract instead of
    failing. `include_tests=False` keeps the VM's own `#[cfg(test)]` items out.
    """
    from rust_module_files import read_rust_module_text

    vm_source = Path(vm_source)
    if not vm_source.is_file():
        raise OSError(f"VM source absent: {vm_source}")
    return read_rust_module_text(vm_source, include_tests=False)


def tier2_safe_owners(
    vm_source: Path = VM_SOURCE,
    surface_paths: Iterable[Path] | None = None,
) -> frozenset[str]:
    """Host owners a Tier-2 method may call, read from the shim + VM data."""
    owners: set[str] = set(load_tier2_host_surface(surface_paths))
    owners |= parse_vm_host_class_families(_vm_source_text(vm_source))
    owners |= set(JDK_TIER2_HOST_OWNERS)
    return frozenset(o for o in owners if not _is_forbidden_owner(o))


@lru_cache(maxsize=1)
def tier2_allowed_opcodes(vm_source: Path = VM_SOURCE) -> frozenset[int]:
    """Opcodes a Tier-2 method may contain, read from the Rust VM decoder."""
    return parse_vm_decoded_opcodes(_vm_source_text(vm_source))


@lru_cache(maxsize=1)
def default_tier2_policy() -> Tier2Policy:
    return Tier2Policy.from_data()


def _load_surface_metadata(
    surface_paths: Iterable[Path],
) -> tuple[
    dict[str, dict[str, set[str]]],
    frozenset[str],
    dict[str, tuple[str | None, tuple[str, ...]]],
    frozenset[str],
]:
    """Load merged backed surface, strict `bytecode_verified_pure` owner set, hierarchy, and client-only classes.

    A class that only has `bytecode_verified_pure` backing (and is NOT also
    `backed_core`, `generated_pure`, or `generated_delegating`) is placed in
    `strict_method_owners` so that ONLY its bytecode-verified safe methods are
    permitted — any tainted method excluded by `gen_shim_surface.py` fails closed.
    """
    merged: dict[str, dict[str, set[str]]] = {}
    broad_backed: set[str] = set()
    verified_only: set[str] = set()
    hierarchy: dict[str, tuple[str | None, tuple[str, ...]]] = {}
    client_only_classes: set[str] = set()
    all_surface_classes: set[str] = set()

    for path in surface_paths:
        raw = json.loads(Path(path).read_text(encoding="utf-8"))
        for co in raw.get("client_only_classes", []):
            if isinstance(co, str) and co:
                client_only_classes.add(co)
        for cls_name, spec in raw.get("classes", {}).items():
            all_surface_classes.add(cls_name)
            backing = spec.get("backing", "backed_core")
            if backing not in VALID_SHIM_BACKINGS:
                raise ValueError(f"{path}: class {cls_name} has invalid backing {backing!r}")
            sup = spec.get("super") if isinstance(spec.get("super"), str) else None
            ifaces = tuple(i for i in spec.get("interfaces", []) if isinstance(i, str))
            if cls_name in hierarchy:
                prev_sup, prev_ifaces = hierarchy[cls_name]
                hierarchy[cls_name] = (
                    prev_sup or sup,
                    tuple(sorted(set(prev_ifaces) | set(ifaces))),
                )
            elif sup is not None or ifaces:
                hierarchy[cls_name] = (sup, ifaces)

            if backing == "signature_only_unbacked":
                continue
            slot = merged.setdefault(cls_name, {"methods": set(), "fields": set(), "at_fields": set()})
            slot["methods"] |= set(spec.get("methods", []))
            slot["fields"] |= set(spec.get("fields", []))
            slot["at_fields"] |= set(spec.get("at_fields", []))
            if backing == "bytecode_verified_pure":
                verified_only.add(cls_name)
            else:
                broad_backed.add(cls_name)

    strict_method_owners = frozenset(verified_only - broad_backed)
    return merged, strict_method_owners, hierarchy, frozenset(client_only_classes), frozenset(all_surface_classes)


@dataclass(frozen=True)
class Tier2Policy:
    """The Tier-2 contract this run classifies against."""

    allowed_opcodes: frozenset[int]
    safe_owners: frozenset[str]
    blocker_reasons: dict[int, str]
    vm_source: Path
    surface_paths: tuple[Path, ...]
    arena_constructible_classes: frozenset[str] = frozenset()
    strict_method_owners: frozenset[str] = frozenset()
    surface_methods: dict[str, frozenset[str]] = field(default_factory=dict)
    surface_fields: dict[str, frozenset[str]] = field(default_factory=dict)
    surface_at_fields: dict[str, frozenset[str]] = field(default_factory=dict)
    surface_hierarchy: dict[str, tuple[str | None, tuple[str, ...]]] = field(default_factory=dict)
    surface_client_only_classes: frozenset[str] = frozenset()
    surface_all_classes: frozenset[str] = frozenset()

    @classmethod
    def from_data(
        cls,
        vm_source: Path = VM_SOURCE,
        surface_paths: Iterable[Path] | None = None,
    ) -> Tier2Policy:
        paths = tuple(surface_paths) if surface_paths is not None else tuple(SHIM_SURFACES.values())
        allowed = tier2_allowed_opcodes(vm_source)
        surface, strict_owners, hierarchy, surface_client_only, surface_all = _load_surface_metadata(paths)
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
            strict_method_owners=strict_owners,
            surface_methods={k: frozenset(v["methods"]) for k, v in surface.items()},
            surface_fields={k: frozenset(v["fields"]) for k, v in surface.items()},
            surface_at_fields={k: frozenset(v["at_fields"]) for k, v in surface.items()},
            surface_hierarchy=hierarchy,
            surface_client_only_classes=surface_client_only,
            surface_all_classes=surface_all,
        )

    def allows_surface_field(self, owner: str, fname: str, fdesc: str, *, allow_at: bool = True) -> bool:
        """Check whether `(owner, fname, fdesc)` is a surface-backed field (public/protected, or AT-widened when `allow_at=True`) on any safe owner."""
        owner = _canon_shaded_guava(owner)
        if owner not in self.safe_owners:
            return False
        sig = f"{fname}:{fdesc}"
        visited: set[str] = set()
        q: deque[str] = deque([owner])
        while q:
            cur = q.popleft()
            if cur in visited:
                continue
            visited.add(cur)
            if sig in self.surface_fields.get(cur, ()):
                return True
            if allow_at and sig in self.surface_at_fields.get(cur, ()):
                return True
            sup, ifaces = self.surface_hierarchy.get(cur, (None, ()))
            if sup:
                q.append(sup)
            for ifc in ifaces:
                q.append(ifc)
        return False

    def has_surface_field_name(self, owner: str, fname: str, *, allow_at: bool = True) -> bool:
        """Check whether `(owner, fname)` exists on a backed surface class (for constant-target ObfuscationReflectionHelper)."""
        owner = _canon_shaded_guava(owner)
        if owner not in self.safe_owners:
            return False
        prefix = f"{fname}:"
        if any(f.startswith(prefix) for f in self.surface_fields.get(owner, ())):
            return True
        if allow_at and any(f.startswith(prefix) for f in self.surface_at_fields.get(owner, ())):
            return True
        return False

    def is_backed_mutable_surface_owner(self, owner: str) -> bool:
        """1:1 mirror of `is_backed_mutable_surface_owner` in `bytecode_subset_vm.rs`."""
        owner = _canon_shaded_guava(owner)
        if owner not in self.safe_owners:
            return False
        if owner in (
            "net/minecraft/world/entity/player/Abilities",
            "net/minecraft/world/food/FoodData",
            "net/minecraft/world/inventory/Slot",
            "net/minecraft/world/level/Level",
            "net/minecraft/core/BlockPos$MutableBlockPos",
            "net/minecraft/server/network/ServerGamePacketListenerImpl",
            "net/minecraft/world/level/block/state/BlockBehaviour$Properties",
            "org/joml/Vector2f",
            "org/joml/Vector2d",
            "org/joml/Vector2i",
            "org/joml/Vector3f",
            "org/joml/Vector3d",
            "org/joml/Vector3i",
            "org/joml/Vector4f",
            "org/joml/Vector4d",
            "org/joml/Quaternionf",
            "org/joml/Quaterniond",
            "org/joml/Matrix3f",
            "org/joml/Matrix4f",
            "org/joml/Matrix3d",
            "org/joml/Matrix4d",
        ) or owner.startswith("kotlin/jvm/internal/Ref$"):
            return True
        visited: set[str] = set()
        q: deque[str] = deque([owner])
        while q:
            cur = q.popleft()
            if cur in visited:
                continue
            visited.add(cur)
            if cur == "net/minecraft/world/entity/Entity":
                return True
            sup, ifaces = self.surface_hierarchy.get(cur, (None, ()))
            if sup:
                q.append(sup)
            for ifc in ifaces:
                q.append(ifc)
        return False

    def allows_surface_method(self, owner: str, mname: str, mdesc: str) -> bool:
        """Check whether `(owner, mname, mdesc)` is backed by the Tier-2 host/verified surface."""
        owner = _canon_shaded_guava(owner)
        mdesc = _canon_shaded_guava_desc(mdesc)
        if owner not in self.safe_owners:
            return False
        if owner not in self.strict_method_owners:
            return True
        if mname in ("equals", "hashCode", "toString", "getClass"):
            return True
        sig = f"{mname}{mdesc}"
        visited: set[str] = set()
        q: deque[str] = deque([owner])
        while q:
            cur = q.popleft()
            if cur in visited:
                continue
            visited.add(cur)
            if cur in self.safe_owners and cur not in self.strict_method_owners:
                return True
            if sig in self.surface_methods.get(cur, ()):
                return True
            if (
                cur != owner
                and (
                    _is_pure_jdk_intrinsic(False, cur, mname, mdesc)
                    or (cur, mname, mdesc) in ALLOWLISTED_SAM_METHODS
                )
            ):
                return True
            sup, ifaces = self.surface_hierarchy.get(cur, (None, ()))
            if sup:
                q.append(sup)
            for ifc in ifaces:
                q.append(ifc)
        return False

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
    "Lnet/minecraftforge/api/distmarker/OnlyIn;",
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
    interfaces: list[str] = field(default_factory=list)
    mixin_targets: list[str] = field(default_factory=list)
    declared_fields: list[tuple[int, str, str]] = field(default_factory=list)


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


_DIST_ARRAY_CLIENT_ANNOTATIONS = {
    "Lnet/neoforged/fml/common/EventBusSubscriber;": "value",
    "Lnet/minecraftforge/fml/common/Mod$EventBusSubscriber;": "value",
    "Lnet/neoforged/fml/common/Mod;": "dist",
}


def _extract_descriptor_types(desc: str) -> list[str]:
    """Return all internal class names (`Lfoo/Bar;` -> `foo/Bar`) inside a JVM descriptor."""
    out: list[str] = []
    i = 0
    n = len(desc)
    while i < n:
        if desc[i] == "L":
            semi = desc.find(";", i + 1)
            if semi == -1:
                break
            out.append(desc[i + 1 : semi])
            i = semi + 1
        else:
            i += 1
    return out


def _read_element_values(
    cur: _Cursor,
    cp: list[Any] | None = None,
    *,
    collect_enums: list[str] | None = None,
    collect_classes: list[str] | None = None,
    collect_strings: list[str] | None = None,
) -> None:
    tag = chr(cur.u1("element_value tag"))
    if tag == "s":
        idx = cur.u2("const_value_index")
        if cp is not None and collect_strings is not None:
            collect_strings.append(_cp_utf8(cp, idx))
    elif tag in "BCDFIJSZ":
        cur.skip(2, "const_value_index")
    elif tag == "e":
        cur.skip(2, "enum_type_name_index")
        const_idx = cur.u2("enum_const_name_index")
        if cp is not None and collect_enums is not None:
            collect_enums.append(_cp_utf8(cp, const_idx))
    elif tag == "c":
        cidx = cur.u2("class_info_index")
        if cp is not None and collect_classes is not None:
            raw = _cp_utf8(cp, cidx)
            if raw.startswith("L") and raw.endswith(";"):
                collect_classes.append(raw[1:-1])
            elif raw:
                collect_classes.append(raw)
    elif tag == "@":
        _read_annotation_descriptor(cur, None)
    elif tag == "[":
        num = cur.u2("array_value num_values")
        for _ in range(num):
            _read_element_values(
                cur,
                cp,
                collect_enums=collect_enums,
                collect_classes=collect_classes,
                collect_strings=collect_strings,
            )
    else:
        raise ClassParseError(f"unknown annotation element_value tag {tag!r}")


def _read_annotation_descriptor(
    cur: _Cursor,
    cp: list[Any] | None,
    mixin_targets_out: list[str] | None = None,
) -> list[str]:
    type_idx = cur.u2("annotation type_index")
    num_pairs = cur.u2("annotation num_element_value_pairs")
    desc = _cp_utf8(cp, type_idx) if cp is not None else None
    is_dist_ann = desc in CLIENT_ONLY_ANNOTATIONS
    dist_param = _DIST_ARRAY_CLIENT_ANNOTATIONS.get(desc) if desc is not None else None
    is_mixin_ann = desc == "Lorg/spongepowered/asm/mixin/Mixin;"
    enum_vals: list[str] = []
    dist_enum_vals: list[str] = []
    mixin_cls: list[str] = []
    mixin_strs: list[str] = []
    for _ in range(num_pairs):
        name_idx = cur.u2("element_name_index")
        ename = _cp_utf8(cp, name_idx) if cp is not None else ""
        if is_dist_ann:
            _read_element_values(cur, cp, collect_enums=enum_vals)
        elif dist_param is not None and ename == dist_param:
            _read_element_values(cur, cp, collect_enums=dist_enum_vals)
        elif is_mixin_ann and ename == "value":
            _read_element_values(cur, cp, collect_classes=mixin_cls)
        elif is_mixin_ann and ename == "targets":
            _read_element_values(cur, cp, collect_strings=mixin_strs)
        else:
            _read_element_values(cur, None)
    if desc is None:
        return []
    if is_dist_ann and enum_vals and "CLIENT" not in enum_vals:
        # e.g. @OnlyIn(Dist.DEDICATED_SERVER) or @Environment(EnvType.SERVER)
        return []
    out = [desc]
    # NeoForge `@Mod(dist = Dist.CLIENT)` marks the entire class client-only, whereas
    # `@EventBusSubscriber(value = Dist.CLIENT)` ONLY disables auto-registration of
    # `@SubscribeEvent` handlers on a dedicated server (common Block/Item classes like
    # `TrackBlockItem` carry it while executing server gameplay methods!).
    if dist_param is not None and dist_enum_vals and set(dist_enum_vals) == {"CLIENT"}:
        if desc == "Lnet/neoforged/fml/common/Mod;":
            out.append("Lnet/neoforged/api/distmarker/OnlyIn;")
        else:
            out.append("__MEGU_CLIENT_EVENT_SUBSCRIBER__")
    if is_mixin_ann and mixin_targets_out is not None:
        for c in mixin_cls:
            mixin_targets_out.append(c)
        for s in mixin_strs:
            cleaned = s.strip()
            if cleaned.startswith("L") and cleaned.endswith(";"):
                cleaned = cleaned[1:-1]
            cleaned = cleaned.replace(".", "/")
            if cleaned:
                mixin_targets_out.append(cleaned)
    return out


def _parse_annotations_attr(
    payload: bytes,
    cp: list[Any],
    mixin_targets_out: list[str] | None = None,
) -> list[str]:
    cur = _Cursor(payload)
    count = cur.u2("num_annotations")
    out: list[str] = []
    for _ in range(count):
        out.extend(_read_annotation_descriptor(cur, cp, mixin_targets_out=mixin_targets_out))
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
    interfaces = [_cp_class_name(cp, cur.u2("interface")) for _ in range(interfaces_count)]

    fields_count = cur.u2("fields_count")
    declared_fields: list[tuple[int, str, str]] = []
    for _ in range(fields_count):
        f_flags = cur.u2("field access_flags")
        f_name = _cp_utf8(cp, cur.u2("field name_index"))
        f_desc = _cp_utf8(cp, cur.u2("field descriptor_index"))
        declared_fields.append((f_flags, f_name, f_desc))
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
    mixin_targets: list[str] = []
    bootstrap_methods: list[tuple[int, list[int]]] = []
    for _ in range(class_attrs):
        attr_name = _cp_utf8(cp, cur.u2("class attr name"))
        attr_len = cur.u4("class attr length")
        payload = cur.take(attr_len, "class attr payload")
        if attr_name in ("RuntimeVisibleAnnotations", "RuntimeInvisibleAnnotations"):
            class_annos.extend(_parse_annotations_attr(payload, cp, mixin_targets_out=mixin_targets))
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
        interfaces=interfaces,
        mixin_targets=mixin_targets,
        declared_fields=declared_fields,
    )


CLIENT_ONLY_OWNER_PREFIXES: tuple[str, ...] = (
    "net/minecraft/client/",
    "com/mojang/blaze3d/",
    "com/mojang/realmsclient/",
    "org/lwjgl/",
    "net/neoforged/neoforge/client/",
    "net/neoforged/fml/client/",
    "net/minecraftforge/client/",
    "net/fabricmc/fabric/api/client/",
    "net/fabricmc/fabric/mixin/client/",
    "me/jellysquid/mods/sodium/client/",
    "net/caffeinemc/mods/sodium/client/",
    "net/irisshaders/iris/",
)
CLIENT_ONLY_ROOT_CLASSES: frozenset[str] = frozenset({
    "net/fabricmc/api/ClientModInitializer",
})
DATAGEN_OWNER_PREFIXES: tuple[str, ...] = (
    "net/minecraft/data/",
    "net/neoforged/neoforge/common/data/",
    "net/neoforged/neoforge/data/event/",
    "net/neoforged/neoforge/client/model/generators/",
    "net/minecraft/gametest/",
)
DATAGEN_ROOT_CLASSES: frozenset[str] = frozenset({
    "net/minecraft/data/DataProvider",
    "net/fabricmc/fabric/api/datagen/v1/DataGeneratorEntrypoint",
    "com/tterrag/registrate/providers/RegistrateProvider",
})
_SUBSCRIBE_EVENT_ANNOTATIONS: frozenset[str] = frozenset({
    "Lnet/neoforged/bus/api/SubscribeEvent;",
    "Lnet/minecraftforge/eventbus/api/SubscribeEvent;",
})

_CONDITIONAL_BRANCH_OPCODES: frozenset[int] = frozenset({
    0x99, 0x9A, 0x9B, 0x9C, 0x9D, 0x9E,  # ifeq..ifle
    0x9F, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4,  # if_icmp*
    0xA5, 0xA6,  # if_acmp*
    0xAA, 0xAB,  # tableswitch, lookupswitch
    0xC6, 0xC7,  # ifnull, ifnonnull
})

# Bounded nested Jar-in-Jar safety limits (NeoForge META-INF/jarjar, Fabric META-INF/jars)
MAX_JARJAR_DEPTH = 3
MAX_JARJAR_ENTRIES = 64
MAX_JARJAR_BYTES = 64 * 1024 * 1024


def _is_client_only_owner(owner: str, extra_client_classes: set[str] | frozenset[str] = frozenset()) -> bool:
    if owner.startswith("net/neoforged/neoforge/client/model/generators/"):
        return False
    # NeoForge `ModelData` / `ModelProperty` live under `client/model/data/`
    # for historical reasons but are exposed on common `BlockEntity.getModelData()`.
    if owner.startswith("net/neoforged/neoforge/client/model/data/"):
        return False
    return (
        owner in extra_client_classes
        or owner in CLIENT_ONLY_ROOT_CLASSES
        or owner.startswith(CLIENT_ONLY_OWNER_PREFIXES)
    )


def _is_datagen_only_owner(owner: str, extra_datagen_classes: set[str] | frozenset[str] = frozenset()) -> bool:
    if owner == "net/minecraft/data/recipes/RecipeCategory" or owner.startswith("net/minecraft/data/worldgen/"):
        return False
    return (
        owner in extra_datagen_classes
        or owner in DATAGEN_ROOT_CLASSES
        or owner.startswith(DATAGEN_OWNER_PREFIXES)
        or "/datafix/" in f"/{owner}/"
        or "/gametest/" in f"/{owner}/"
    )


def _is_client_or_non_gameplay_class(parsed: ParsedClass) -> bool:
    name = parsed.this_class
    if _is_client_only_owner(name) or _is_datagen_only_owner(name):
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
    if _is_safe_granular_owner(owner):
        return None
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


_CORE_RUNTIME_NAMESPACE_PREFIXES: tuple[str, ...] = (
    "java/",
    "javax/",
    "jdk/",
    "sun/",
    "com/sun/",
    "org/w3c/",
    "org/xml/",
    "org/ietf/",
    "org/omg/",
    "net/minecraft/",
    "com/mojang/",
    "net/neoforged/",
    "net/minecraftforge/",
    "cpw/mods/",
    "org/spongepowered/",
    "org/objectweb/asm/",
    "io/netty/",
    "com/google/",
    "org/apache/",
    "org/slf4j/",
    "it/unimi/dsi/",
    "org/joml/",
    "org/lwjgl/",
    "com/electronwill/",
    "kotlin/",
    "kotlinx/",
    "scala/",
    "org/jetbrains/",
    "org/checkerframework/",
    "com/ibm/icu/",
    "oshi/",
    "ca/weblite/",
    "joptsimple/",
)

_RETURN_OPCODES = frozenset({0xac, 0xad, 0xae, 0xaf, 0xb0, 0xb1})


def _is_fabric_intermediary_class(internal: str) -> bool:
    """1:1 mirror of `is_fabric_intermediary_class` in `bytecode_subset_vm.rs`."""
    if not internal.startswith("net/minecraft/class_"):
        return False
    rest = internal[len("net/minecraft/class_") :]
    digits = rest.split("$", 1)[0]
    return bool(digits) and digits.isascii() and digits.isdigit()


def _is_runtime_or_loader_core_namespace(internal: str) -> bool:
    """1:1 mirror of `is_runtime_or_loader_core_namespace` in `bytecode_subset_vm.rs`."""
    if _classify_symbol_security(internal) is not None:
        return True
    return internal.startswith(_CORE_RUNTIME_NAMESPACE_PREFIXES)


def _is_absent_optional_dep_owner(
    owner: str,
    pool_classes: set[str] | frozenset[str],
    policy: Tier2Policy,
    absent_dep_classes: set[str] | frozenset[str] = frozenset(),
    closed_world: bool = False,
) -> bool:
    """1:1 mirror of `VerifiedClassPool::is_absent_optional_dep_class` (Pillar 2)."""
    if not owner or owner.startswith("["):
        return False
    if _classify_symbol_security(owner) is not None:
        return False
    if _is_fabric_intermediary_class(owner):
        return owner not in pool_classes
    if owner in absent_dep_classes:
        return True
    if not closed_world:
        return False
    if (
        _is_runtime_or_loader_core_namespace(owner)
        or owner in pool_classes
        or owner in policy.safe_owners
        or owner in policy.surface_all_classes
        or owner in ARENA_VALUE_CLASSES
        or owner in BUILTIN_ARENA_CONSTRUCTORS
    ):
        return False
    return "/" in owner


def _descriptor_mentions_absent_optional_dep(
    descriptor: str,
    pool_classes: set[str] | frozenset[str],
    policy: Tier2Policy,
    absent_dep_classes: set[str] | frozenset[str] = frozenset(),
    closed_world: bool = False,
) -> bool:
    for m in _DESCRIPTOR_CLASS_RE.finditer(descriptor):
        if _is_absent_optional_dep_owner(
            m.group(1),
            pool_classes,
            policy,
            absent_dep_classes,
            closed_world,
        ):
            return True
    return False


def _has_clean_path_to_return(
    code: bytes,
    live_offsets: set[int] | frozenset[int] | None,
    bad_pcs: set[int] | frozenset[int],
) -> bool:
    """1:1 mirror of `has_clean_path_to_return` in `bytecode_subset_vm.rs` (Pillar 1).

    Returns `True` iff at least one normal intra-procedural control-flow path exists
    from `pc = 0` to a normal `*return` without executing any byte offset in `bad_pcs`
    (nor dead server offsets nor `athrow`). Exception-handler edges are NEVER followed.
    """
    n = len(code)
    if n == 0 or 0 in bad_pcs or (live_offsets is not None and 0 not in live_offsets):
        return False
    visited: set[int] = {0}
    queue: deque[int] = deque([0])
    while queue:
        pc = queue.popleft()
        if pc in bad_pcs or (live_offsets is not None and pc not in live_offsets):
            continue
        if pc < 0 or pc >= n:
            continue
        op = code[pc]
        if op in _RETURN_OPCODES:
            return True
        if op == 0xbf:  # athrow
            continue
        w = _raw_jvm_insn_len(code, pc)
        if w is None:
            continue
        if op == 0xa7:  # goto
            if pc + 3 <= n:
                nxt = pc + struct.unpack(">h", code[pc + 1 : pc + 3])[0]
                if 0 <= nxt < n and nxt not in visited and nxt not in bad_pcs:
                    visited.add(nxt)
                    queue.append(nxt)
        elif op == 0xc8:  # goto_w
            if pc + 5 <= n:
                nxt = pc + struct.unpack(">i", code[pc + 1 : pc + 5])[0]
                if 0 <= nxt < n and nxt not in visited and nxt not in bad_pcs:
                    visited.add(nxt)
                    queue.append(nxt)
        elif op in _CONDITIONAL_BRANCH_OPCODES:
            if pc + 3 <= n:
                t1 = pc + struct.unpack(">h", code[pc + 1 : pc + 3])[0]
                t2 = pc + w
                for nxt in (t1, t2):
                    if 0 <= nxt < n and nxt not in visited and nxt not in bad_pcs:
                        visited.add(nxt)
                        queue.append(nxt)
        elif op == 0xaa:  # tableswitch
            pad = (4 - ((pc + 1) % 4)) % 4
            off = pc + 1 + pad
            if off + 12 <= n:
                default, low, high = struct.unpack(">iii", code[off : off + 12])
                count = high - low + 1
                if 0 <= count <= 4096 and off + 12 + count * 4 <= n:
                    targets = [pc + default]
                    for i in range(count):
                        rel = struct.unpack(">i", code[off + 12 + i * 4 : off + 16 + i * 4])[0]
                        targets.append(pc + rel)
                    for nxt in targets:
                        if 0 <= nxt < n and nxt not in visited and nxt not in bad_pcs:
                            visited.add(nxt)
                            queue.append(nxt)
        elif op == 0xab:  # lookupswitch
            pad = (4 - ((pc + 1) % 4)) % 4
            off = pc + 1 + pad
            if off + 8 <= n:
                default, npairs = struct.unpack(">ii", code[off : off + 8])
                if 0 <= npairs <= 4096 and off + 8 + npairs * 8 <= n:
                    targets = [pc + default]
                    for i in range(npairs):
                        rel = struct.unpack(">i", code[off + 12 + i * 8 : off + 16 + i * 8])[0]
                        targets.append(pc + rel)
                    for nxt in targets:
                        if 0 <= nxt < n and nxt not in visited and nxt not in bad_pcs:
                            visited.add(nxt)
                            queue.append(nxt)
        else:
            nxt = pc + w
            if 0 <= nxt < n and nxt not in visited and nxt not in bad_pcs:
                visited.add(nxt)
                queue.append(nxt)
    return False


def _validate_invokedynamic(
    parsed: ParsedClass,
    cp_idx: int,
    mod_classes: set[str],
    policy: Tier2Policy,
    pool_calls_out: set[tuple[str, str]] | None = None,
    pool_clinit_out: set[str] | None = None,
    client_classes: set[str] | frozenset[str] = frozenset(),
    datagen_classes: set[str] | frozenset[str] = frozenset(),
    saw_branch: bool = False,
    pool_call_sites_out: list[tuple[int, str, str]] | None = None,
    pc: int = 0,
    absent_dep_classes: set[str] | frozenset[str] = frozenset(),
    closed_world_optional_deps: bool = False,
    absent_dep_pcs_out: dict[int, str] | None = None,
    client_only_pcs_out: dict[int, str] | None = None,
) -> tuple[str | None, int]:
    """Validate one `0xBA invokedynamic` site against the VM's bounded allowlist.

    Returns `(blocker_or_None, client_trap_count)`.
    """
    cp = parsed.cp
    if cp_idx <= 0 or cp_idx >= len(cp) or cp[cp_idx] is None or cp[cp_idx][0] != CP_INVOKE_DYNAMIC:
        return "invokedynamic_non_trivial", 0
    _, bsm_idx, nat_idx = cp[cp_idx]
    if bsm_idx < 0 or bsm_idx >= len(parsed.bootstrap_methods):
        return "invokedynamic_non_trivial", 0
    if nat_idx <= 0 or nat_idx >= len(cp) or cp[nat_idx] is None or cp[nat_idx][0] != CP_NAME_AND_TYPE:
        return "invokedynamic_non_trivial", 0
    _, cs_name_idx, _cs_desc_idx = cp[nat_idx]
    cs_name = _cp_utf8(cp, cs_name_idx)

    bsm_ref, bsm_args = parsed.bootstrap_methods[bsm_idx]
    if bsm_ref <= 0 or bsm_ref >= len(cp) or cp[bsm_ref] is None or cp[bsm_ref][0] != CP_METHOD_HANDLE:
        return "invokedynamic_non_trivial", 0
    _, ref_kind, ref_idx = cp[bsm_ref]
    if ref_kind != 6:  # REF_invokeStatic
        return "invokedynamic_non_trivial", 0
    try:
        bsm_owner, bsm_name, _bsm_desc = _cp_member_ref(cp, ref_idx)
    except ClassParseError:
        return "invokedynamic_non_trivial", 0

    if bsm_owner == "java/lang/invoke/StringConcatFactory" and bsm_name in (
        "makeConcatWithConstants",
        "makeConcat",
    ):
        return None, 0

    if bsm_owner == "java/lang/runtime/ObjectMethods" and bsm_name == "bootstrap":
        if cs_name in ("toString", "hashCode", "equals") and len(bsm_args) >= 2:
            try:
                rec_cls = _cp_class_name(cp, bsm_args[0])
            except ClassParseError:
                return "invokedynamic_non_trivial", 0
            if rec_cls == parsed.this_class:
                return None, 0
        return "invokedynamic_non_trivial", 0

    if bsm_owner == "java/lang/runtime/SwitchBootstraps" and bsm_name in (
        "typeSwitch",
        "enumSwitch",
    ):
        return None, 0

    if bsm_owner == "java/lang/invoke/LambdaMetafactory" and bsm_name in (
        "metafactory",
        "altMetafactory",
    ):
        if len(bsm_args) < 3:
            return "invokedynamic_non_trivial", 0
        if bsm_name == "altMetafactory" and len(bsm_args) >= 4:
            flag_entry = cp[bsm_args[3]] if 0 < bsm_args[3] < len(cp) else None
            if flag_entry is not None and flag_entry[0] == CP_INTEGER and (flag_entry[1] & 1) != 0:
                return "invokedynamic_non_trivial", 0
        impl_mh = cp[bsm_args[1]] if 0 < bsm_args[1] < len(cp) else None
        if impl_mh is None or impl_mh[0] != CP_METHOD_HANDLE:
            return "invokedynamic_non_trivial", 0
        _, impl_kind, impl_ref = impl_mh
        if not (5 <= impl_kind <= 9):
            return "invokedynamic_non_trivial", 0
        try:
            impl_owner, impl_name, impl_desc = _cp_member_ref(cp, impl_ref)
        except ClassParseError:
            return "invokedynamic_non_trivial", 0
        impl_owner = _canon_shaded_guava(impl_owner)
        impl_is_static = impl_kind == 6
        if _is_datagen_only_owner(impl_owner, datagen_classes) or _descriptor_mentions_datagen_only(
            impl_desc, datagen_classes
        ):
            # Datagen method references / builder callbacks (e.g. Registrate `.blockstate(AssetLookup::...)`)
            # never execute on a gameplay server; VerifiedClassPool lowers them to `Insn::ClientOnlyTrap`.
            return None, 1
        if _is_client_only_owner(impl_owner, client_classes):
            # Deferred lambda / method-reference targeting a Dist.CLIENT-only class
            # (e.g. `CreateRegistrate.blockModel(() -> BracketedKineticBlockModel::new)`):
            # `MakeLambda` allocates a closure whose body lowers to fail-closed
            # `Insn::ClientOnlyTrap` and never executes on a dedicated server.
            return None, 1
        if _is_absent_optional_dep_owner(
            impl_owner,
            mod_classes,
            policy,
            absent_dep_classes,
            closed_world_optional_deps,
        ):
            if absent_dep_pcs_out is not None:
                absent_dep_pcs_out[pc] = impl_owner
            return None, 0
        if _is_safe_granular_call(impl_is_static, impl_owner, impl_name, impl_desc):
            return None, 0
        if impl_kind == 8 and impl_name == "<init>" and impl_owner in BUILTIN_ARENA_CONSTRUCTORS:
            if impl_desc in BUILTIN_ARENA_CONSTRUCTORS[impl_owner]:
                return None, 0
            return f"invokedynamic_lambda_target:{impl_owner}.{impl_name}", 0
        sec = _classify_symbol_security(impl_owner)
        if sec:
            return sec, 0
        if _is_pure_jdk_intrinsic(impl_is_static, impl_owner, impl_name, impl_desc):
            return None, 0
        if not impl_is_static and (impl_owner, impl_name, impl_desc) in ALLOWLISTED_SAM_METHODS:
            return None, 0
        if impl_kind == 8 and impl_name == "<init>":
            if impl_owner in BUILTIN_ARENA_CONSTRUCTORS:
                if impl_desc in BUILTIN_ARENA_CONSTRUCTORS[impl_owner]:
                    return None, 0
                return f"invokedynamic_lambda_target:{impl_owner}.{impl_name}", 0
            if impl_owner in (ARENA_VALUE_CLASSES | policy.arena_constructible_classes):
                if impl_owner in policy.strict_method_owners and not policy.allows_surface_method(
                    impl_owner, impl_name, impl_desc
                ):
                    return f"invokedynamic_lambda_target:{impl_owner}.{impl_name}", 0
                return None, 0
            if impl_owner in mod_classes:
                if pool_calls_out is not None:
                    pool_calls_out.add((impl_owner, f"{impl_name}{impl_desc}"))
                if pool_call_sites_out is not None:
                    pool_call_sites_out.append((pc, impl_owner, f"{impl_name}{impl_desc}"))
                if pool_clinit_out is not None:
                    pool_clinit_out.add(impl_owner)
                return None, 0
        if impl_owner == parsed.this_class or impl_owner in mod_classes:
            if pool_calls_out is not None:
                pool_calls_out.add((impl_owner, f"{impl_name}{impl_desc}"))
            if pool_call_sites_out is not None:
                pool_call_sites_out.append((pc, impl_owner, f"{impl_name}{impl_desc}"))
            if pool_clinit_out is not None and impl_owner != parsed.this_class:
                pool_clinit_out.add(impl_owner)
            return None, 0
        if policy.allows_surface_method(impl_owner, impl_name, impl_desc):
            return None, 0
        return f"invokedynamic_lambda_target:{impl_owner}.{impl_name}", 0

    return f"invokedynamic_non_trivial:{bsm_owner}.{bsm_name}", 0


@dataclass
class _MethodScanFacts:
    tier: str
    blockers: list[str]
    used_arena: bool
    client_traps: int
    pool_calls: set[tuple[str, str]]
    pool_clinit_deps: set[str]
    service_loader_targets: set[str] = field(default_factory=set)
    guarded_pool_calls: set[tuple[str, str]] = field(default_factory=set)
    pool_call_sites: list[tuple[int, str, str]] = field(default_factory=list)
    lambda_capture_pcs: frozenset[int] = frozenset()
    service_loader_sites: list[tuple[int, str]] = field(default_factory=list)
    absent_dep_pcs: dict[int, str] = field(default_factory=dict)
    client_only_pcs: dict[int, str] = field(default_factory=dict)
    live_offsets: frozenset[int] | None = None
    is_entry_trapped: bool = False
    absent_dep_traps: int = 0


_DESCRIPTOR_CLASS_RE = re.compile(r"L([^;]+);")


def _descriptor_mentions_client_only(
    descriptor: str,
    client_classes: set[str] | frozenset[str] = frozenset(),
) -> bool:
    for m in _DESCRIPTOR_CLASS_RE.finditer(descriptor):
        if _is_client_only_owner(m.group(1), client_classes):
            return True
    return False


def _descriptor_mentions_datagen_only(
    descriptor: str,
    datagen_classes: set[str] | frozenset[str] = frozenset(),
) -> bool:
    for m in _DESCRIPTOR_CLASS_RE.finditer(descriptor):
        if _is_datagen_only_owner(m.group(1), datagen_classes):
            return True
    return False


def _raw_jvm_insn_len(code: bytes, pc: int) -> int | None:
    """Raw JVMS instruction width at `pc` (1:1 mirror of `raw_jvm_insn_len` in `bytecode_subset_vm.rs`)."""
    n = len(code)
    if pc >= n:
        return None
    op = code[pc]
    if op == 0xaa:
        pad = (4 - ((pc + 1) % 4)) % 4
        base = pc + 1 + pad
        if base + 12 > n:
            return None
        _def, lo, hi = struct.unpack(">iii", code[base : base + 12])
        if hi < lo or (hi - lo + 1) > 4096:
            return None
        total = (base + 12 + (hi - lo + 1) * 4) - pc
        return total if pc + total <= n else None
    if op == 0xab:
        pad = (4 - ((pc + 1) % 4)) % 4
        base = pc + 1 + pad
        if base + 8 > n:
            return None
        _def, npairs = struct.unpack(">ii", code[base : base + 8])
        if npairs < 0 or npairs > 4096:
            return None
        total = (base + 8 + npairs * 8) - pc
        return total if pc + total <= n else None
    if op == 0xc4:
        if pc + 1 >= n:
            return None
        total = 6 if code[pc + 1] == 0x84 else 4
        return total if pc + total <= n else None
    oplen = OPCODE_OPERAND_LEN.get(op, 0)
    total = 1 + oplen
    return total if pc + total <= n else None


def _count_descriptor_params_and_ret(desc: str) -> tuple[int, bool] | None:
    if not desc.startswith("("):
        return None
    close = desc.find(")")
    if close < 0 or close + 1 >= len(desc):
        return None
    params = desc[1:close]
    count = 0
    i = 0
    while i < len(params):
        ch = params[i]
        if ch == "[":
            i += 1
            continue
        if ch == "L":
            semi = params.find(";", i + 1)
            if semi < 0:
                return None
            count += 1
            i = semi + 1
        elif ch in "ZBCSIFJD":
            count += 1
            i += 1
        else:
            return None
    return count, desc[close + 1 :] != "V"


def _compute_dedicated_server_live_offsets(
    code: bytes,
    cp: list[Any],
    exception_table: tuple[tuple[int, int, int, str | None], ...],
) -> set[int] | None:
    """1:1 mirror of `compute_dedicated_server_live_offsets` in `bytecode_subset_vm.rs`.

    Returns the set of dedicated-server-reachable bytecode offsets when at least one
    `Dist` / `FMLEnvironment.dist` / `FMLLoader.getDist()` / `DatagenModLoader.isRunningDataGen()`
    branch is proven constant; returns `None` otherwise so normal methods pay zero overhead.
    """
    n = len(code)
    has_probe = False
    scan = 0
    while scan < n:
        w = _raw_jvm_insn_len(code, scan)
        if w is None:
            return None
        op = code[scan]
        if op in (0xb2, 0xb6, 0xb8) and scan + 2 < n:
            idx = struct.unpack(">H", code[scan + 1 : scan + 3])[0]
            try:
                cls, name, _ = _cp_member_ref(cp, idx)
            except ClassParseError:
                cls, name = "", ""
            if op == 0xb2 and (cls, name) in (
                ("net/neoforged/fml/loading/FMLEnvironment", "dist"),
                ("net/minecraftforge/fml/loading/FMLEnvironment", "dist"),
                ("net/neoforged/api/distmarker/Dist", "CLIENT"),
                ("net/neoforged/api/distmarker/Dist", "DEDICATED_SERVER"),
                ("net/minecraftforge/api/distmarker/Dist", "CLIENT"),
                ("net/minecraftforge/api/distmarker/Dist", "DEDICATED_SERVER"),
            ):
                has_probe = True
                break
            if op in (0xb6, 0xb8) and (cls, name) in (
                ("net/neoforged/neoforge/data/loading/DatagenModLoader", "isRunningDataGen"),
                ("net/minecraftforge/data/loading/DatagenModLoader", "isRunningDataGen"),
                ("net/neoforged/fml/loading/FMLLoader", "getDist"),
                ("net/minecraftforge/fml/loading/FMLLoader", "getDist"),
            ):
                has_probe = True
                break
        scan += w
    if not has_probe:
        return None

    # Symbolic tags: 0=Unknown, 1=DistServer, 2=DistClient, 3=BoolTrue, 4=BoolFalse
    UNK, DIST_SRV, DIST_CLI, B_TRUE, B_FALSE = 0, 1, 2, 3, 4
    live: set[int] = set()
    branch_consensus: dict[int, bool | None] = {}
    visited: dict[int, list[int]] = {}
    worklist: deque[tuple[int, list[int]]] = deque([(0, [])])
    activated_handlers: set[int] = set()
    steps = 0

    while worklist:
        pc, stk = worklist.popleft()
        steps += 1
        if steps > 16384 or pc < 0 or pc >= n:
            return None
        prev = visited.get(pc)
        if prev is None:
            visited[pc] = list(stk)
        elif len(prev) != len(stk):
            if not prev:
                continue
            visited[pc] = []
            stk = []
        else:
            diff = False
            for i in range(len(prev)):
                m = prev[i] if prev[i] == stk[i] else UNK
                if m != prev[i]:
                    prev[i] = m
                    diff = True
            if not diff:
                continue
            stk = list(prev)

        live.add(pc)
        for hi, (sp, ep, hp, _catch) in enumerate(exception_table):
            if sp <= pc < ep and hi not in activated_handlers:
                activated_handlers.add(hi)
                worklist.append((hp, [UNK]))

        w = _raw_jvm_insn_len(code, pc)
        if w is None:
            return None
        op = code[pc]
        nxt = pc + w

        if op in (0x99, 0x9a, 0xa5, 0xa6):
            rel = struct.unpack(">h", code[pc + 1 : pc + 3])[0]
            tgt = pc + rel
            if tgt < 0 or tgt >= n:
                return None
            proven: bool | None = None
            if op == 0x99:
                top = stk.pop() if stk else UNK
                proven = True if top == B_FALSE else (False if top == B_TRUE else None)
            elif op == 0x9a:
                top = stk.pop() if stk else UNK
                proven = False if top == B_FALSE else (True if top == B_TRUE else None)
            else:
                b = stk.pop() if stk else UNK
                a = stk.pop() if stk else UNK
                eq: bool | None = None
                if (a, b) in ((DIST_SRV, DIST_CLI), (DIST_CLI, DIST_SRV)):
                    eq = False
                elif (a, b) in ((DIST_SRV, DIST_SRV), (DIST_CLI, DIST_CLI)):
                    eq = True
                if eq is not None:
                    proven = eq if op == 0xa5 else (not eq)
            if pc not in branch_consensus:
                branch_consensus[pc] = proven
            elif branch_consensus[pc] != proven:
                branch_consensus[pc] = None
            decision = branch_consensus[pc]
            if decision is True:
                worklist.append((tgt, stk))
            elif decision is False:
                if nxt < n:
                    worklist.append((nxt, stk))
            else:
                worklist.append((tgt, list(stk)))
                if nxt < n:
                    worklist.append((nxt, stk))
            continue

        if op == 0xa7:
            tgt = pc + struct.unpack(">h", code[pc + 1 : pc + 3])[0]
            if tgt < 0 or tgt >= n:
                return None
            worklist.append((tgt, stk))
            continue
        if op == 0xc8:
            tgt = pc + struct.unpack(">i", code[pc + 1 : pc + 5])[0]
            if tgt < 0 or tgt >= n:
                return None
            worklist.append((tgt, stk))
            continue
        if op in (0x9b, 0x9c, 0x9d, 0x9e, 0xc6, 0xc7):
            if stk:
                stk.pop()
            tgt = pc + struct.unpack(">h", code[pc + 1 : pc + 3])[0]
            if tgt < 0 or tgt >= n:
                return None
            worklist.append((tgt, list(stk)))
            if nxt < n:
                worklist.append((nxt, stk))
            continue
        if op in (0x9f, 0xa0, 0xa1, 0xa2, 0xa3, 0xa4):
            if stk:
                stk.pop()
            if stk:
                stk.pop()
            tgt = pc + struct.unpack(">h", code[pc + 1 : pc + 3])[0]
            if tgt < 0 or tgt >= n:
                return None
            worklist.append((tgt, list(stk)))
            if nxt < n:
                worklist.append((nxt, stk))
            continue
        if op == 0xaa:
            if stk:
                stk.pop()
            pad = (4 - ((pc + 1) % 4)) % 4
            base = pc + 1 + pad
            deft, lo, hi = struct.unpack(">iii", code[base : base + 12])
            for rel in (deft, *(struct.unpack(">i", code[base + 12 + i * 4 : base + 16 + i * 4])[0] for i in range(hi - lo + 1))):
                tgt = pc + rel
                if tgt < 0 or tgt >= n:
                    return None
                worklist.append((tgt, list(stk)))
            continue
        if op == 0xab:
            if stk:
                stk.pop()
            pad = (4 - ((pc + 1) % 4)) % 4
            base = pc + 1 + pad
            deft, npairs = struct.unpack(">ii", code[base : base + 8])
            for rel in (deft, *(struct.unpack(">i", code[base + 8 + i * 8 + 4 : base + 12 + i * 8 + 4])[0] for i in range(npairs))):
                tgt = pc + rel
                if tgt < 0 or tgt >= n:
                    return None
                worklist.append((tgt, list(stk)))
            continue
        if op in (0xac, 0xad, 0xae, 0xaf, 0xb0, 0xb1, 0xbf):
            continue

        if op == 0xb2:
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            try:
                cls, name, _ = _cp_member_ref(cp, idx)
            except ClassParseError:
                cls, name = "", ""
            if (cls, name) in (
                ("net/neoforged/fml/loading/FMLEnvironment", "dist"),
                ("net/minecraftforge/fml/loading/FMLEnvironment", "dist"),
                ("net/neoforged/api/distmarker/Dist", "DEDICATED_SERVER"),
                ("net/minecraftforge/api/distmarker/Dist", "DEDICATED_SERVER"),
            ):
                stk.append(DIST_SRV)
            elif (cls, name) in (
                ("net/neoforged/api/distmarker/Dist", "CLIENT"),
                ("net/minecraftforge/api/distmarker/Dist", "CLIENT"),
            ):
                stk.append(DIST_CLI)
            else:
                stk.append(UNK)
        elif op in (0xb6, 0xb7, 0xb8, 0xb9):
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            try:
                cls, name, desc = _cp_member_ref(cp, idx)
            except ClassParseError:
                stk.clear()
                cls, name, desc = "", "", ""
            pr = _count_descriptor_params_and_ret(desc) if desc else None
            if pr is None:
                stk.clear()
            else:
                nparams, has_ret = pr
                for _ in range(nparams):
                    if stk:
                        stk.pop()
                recv = None if op == 0xb8 else (stk.pop() if stk else UNK)
                if has_ret:
                    if cls in ("net/neoforged/api/distmarker/Dist", "net/minecraftforge/api/distmarker/Dist") and name == "isClient" and recv == DIST_SRV:
                        stk.append(B_FALSE)
                    elif cls in ("net/neoforged/api/distmarker/Dist", "net/minecraftforge/api/distmarker/Dist") and name == "isDedicatedServer" and recv == DIST_SRV:
                        stk.append(B_TRUE)
                    elif cls in ("net/neoforged/neoforge/data/loading/DatagenModLoader", "net/minecraftforge/data/loading/DatagenModLoader") and name == "isRunningDataGen":
                        stk.append(B_FALSE)
                    elif cls in ("net/neoforged/fml/loading/FMLLoader", "net/minecraftforge/fml/loading/FMLLoader") and name == "getDist":
                        stk.append(DIST_SRV)
                    else:
                        stk.append(UNK)
        elif op == 0x57:
            if stk:
                stk.pop()
        elif op == 0x59:
            stk.append(stk[-1] if stk else UNK)
        elif (0x01 <= op <= 0x2d) or op == 0xbb:
            stk.append(UNK)
        elif 0x2e <= op <= 0x35:
            if stk:
                stk.pop()
            if stk:
                stk.pop()
            stk.append(UNK)
        elif (0x36 <= op <= 0x4e) or op in (0xb3, 0xc2, 0xc3):
            if stk:
                stk.pop()
        elif 0x4f <= op <= 0x56:
            for _ in range(3):
                if stk:
                    stk.pop()
        elif op == 0xb5:
            if stk:
                stk.pop()
            if stk:
                stk.pop()
        else:
            stk.clear()
        if nxt < n:
            worklist.append((nxt, stk))

    if not any(v is not None for v in branch_consensus.values()):
        return None
    return live


def _is_safe_constant_private_field(
    target_class: str,
    field_name: str,
    is_write: bool,
    policy: Tier2Policy,
) -> bool:
    """1:1 mirror of `is_safe_constant_private_field` in `bytecode_subset_vm.rs`."""
    if _classify_symbol_security(target_class) is not None:
        return False
    explicit_rw = (
        ("net/minecraft/world/level/block/state/BlockBehaviour$Properties", "drops"),
        ("net/minecraft/server/network/ServerGamePacketListenerImpl", "aboveGroundTickCount"),
        ("net/minecraft/server/network/ServerGamePacketListenerImpl", "aboveGroundVehicleTickCount"),
    )
    if (target_class, field_name) in explicit_rw:
        return True
    if is_write:
        return False
    return policy.has_surface_field_name(target_class, field_name, allow_at=True)


def _scan_method_detailed(
    parsed: ParsedClass,
    method: ParsedMethod,
    pool_classes: set[str],
    policy: Tier2Policy,
    client_classes: set[str] | frozenset[str] = frozenset(),
    datagen_classes: set[str] | frozenset[str] = frozenset(),
    absent_dep_classes: set[str] | frozenset[str] = frozenset(),
    closed_world_optional_deps: bool = False,
) -> _MethodScanFacts:
    """Scan one method for direct blockers + multi-class pool call-graph dependencies."""
    blockers: list[str] = []
    used_arena = False
    client_traps = 0
    pool_calls: set[tuple[str, str]] = set()
    guarded_pool_calls: set[tuple[str, str]] = set()
    pool_clinit_deps: set[str] = set()
    service_loader_targets: set[str] = set()
    pool_call_sites: list[tuple[int, str, str]] = []
    lambda_capture_pcs: set[int] = set()
    service_loader_sites: list[tuple[int, str]] = []
    absent_dep_pcs: dict[int, str] = {}
    client_only_pcs: dict[int, str] = {}

    # JVMS §5.4.3: a method annotated `@OnlyIn(Dist.CLIENT)` / `@Environment(EnvType.CLIENT)`
    # or whose parameter/return descriptor mentions a Dist.CLIENT-only or datagen-only class
    # can never be legitimately invoked on a dedicated gameplay server; VerifiedClassPool lowers
    # it to a fail-closed `Insn::ClientOnlyTrap` rather than poisoning server methods on the class.
    if (
        any(anno in CLIENT_ONLY_ANNOTATIONS for anno in method.annotations)
        or (
            "__MEGU_CLIENT_EVENT_SUBSCRIBER__" in parsed.annotations
            and any(anno in _SUBSCRIBE_EVENT_ANNOTATIONS for anno in method.annotations)
        )
        or _descriptor_mentions_client_only(method.descriptor, client_classes)
        or _descriptor_mentions_datagen_only(method.descriptor, datagen_classes)
    ):
        return _MethodScanFacts(
            TIER2_ZERO_JVM_WASM,
            [],
            False,
            1,
            pool_calls,
            pool_clinit_deps,
            is_entry_trapped=True,
        )

    # Pillar 2 (JVMS §5.3.5): a method whose descriptor mentions an absent optional third-party
    # mod class or cross-loader Fabric intermediary class cannot be invoked on this server;
    # VerifiedClassPool lowers it to a fail-closed `Insn::AbsentOptionalDepTrap`.
    if _descriptor_mentions_absent_optional_dep(
        method.descriptor,
        pool_classes,
        policy,
        absent_dep_classes,
        closed_world_optional_deps,
    ):
        return _MethodScanFacts(
            TIER2_ZERO_JVM_WASM,
            [],
            False,
            0,
            pool_calls,
            pool_clinit_deps,
            is_entry_trapped=True,
            absent_dep_traps=1,
        )

    for anno in method.annotations:
        if anno in UNLIFTABLE_MIXIN_ANNOTATIONS:
            blockers.append(f"unliftable_mixin:{UNLIFTABLE_MIXIN_ANNOTATIONS[anno]}")

    if (method.access_flags & ACC_NATIVE) != 0:
        blockers.append("native_method")
    if method.code is None:
        if blockers:
            return _MethodScanFacts(TIER3_MINIMAL_JVM, blockers, False, 0, pool_calls, pool_clinit_deps)
        return _MethodScanFacts(TIER1_DATA_DRIVEN, [], False, 0, pool_calls, pool_clinit_deps)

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
                if catch_cls is not None and catch_cls not in _SAFE_GRANULAR_CONSTRUCTIBLE_OWNERS:
                    sec = _classify_symbol_security(catch_cls)
                    if sec:
                        blockers.append(sec)

    code = method.code
    n = len(code)
    live_offsets = _compute_dedicated_server_live_offsets(code, parsed.cp, method.exception_table)
    # Pre-scan branch targets for basic-block boundaries (1:1 mirror of `verify_constant_obf_reflection`).
    branch_target_pcs: set[int] = set()
    scan_pc = 0
    while scan_pc < n:
        sw = _raw_jvm_insn_len(code, scan_pc)
        if sw is None:
            break
        sop = code[scan_pc]
        if sop in _CONDITIONAL_BRANCH_OPCODES or sop == 0xa7:
            branch_target_pcs.add(scan_pc + struct.unpack(">h", code[scan_pc + 1 : scan_pc + 3])[0])
        elif sop == 0xc8:
            branch_target_pcs.add(scan_pc + struct.unpack(">i", code[scan_pc + 1 : scan_pc + 5])[0])
        scan_pc += sw

    pc = 0
    # Deferred synthetic lambdas (`ACC_SYNTHETIC` + `lambda$...`, e.g. `DistExecutor.safeRunForDist`
    # or `CreateRegistrate.customRenderedItem(() -> ClientModel::new)`) are only invoked if their
    # caller takes the client branch; lowering client/datagen sites inside them to `Insn::ClientOnlyTrap`
    # matches `bytecode_subset_vm.rs` 1:1 and remains strictly fail-closed if ever invoked on server.
    # Authoritative Vanilla 1.21.1 / NeoForge 21.1.172 dedicated-server-dead client
    # rendering callbacks: dedicated server never invokes these overrides, and Rust VM
    # lowers any client-only API references inside them to fail-closed `Insn::ClientOnlyTrap`
    # (hard security blockers like reflection/IO/unsafe inside them STILL fail closed).
    _SERVER_DEAD_CLIENT_CALLBACKS = {
        (
            "animateTick",
            "(Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/util/RandomSource;)V",
        ),
        (
            "appendHoverText",
            "(Lnet/minecraft/world/item/ItemStack;Lnet/minecraft/world/item/Item$TooltipContext;Ljava/util/List;Lnet/minecraft/world/item/TooltipFlag;)V",
        ),
        ("initializeClient", "(Ljava/util/function/Consumer;)V"),
        ("getModelData", "()Lnet/neoforged/neoforge/client/model/data/ModelData;"),
        ("getRenderBoundingBox", "()Lnet/minecraft/world/phys/AABB;"),
        ("getTooltipImage", "(Lnet/minecraft/world/item/ItemStack;)Ljava/util/Optional;"),
    }
    saw_branch = (
        ((method.access_flags & 0x1000) != 0 and method.name.startswith("lambda$"))
        or (method.name, method.descriptor) in _SERVER_DEAD_CLIENT_CALLBACKS
    )
    last_ldc_class: str | None = None
    last_ldc_string: str | None = None
    prev_was_dist_client = False
    # Basic-block instruction history for constant-target ObfuscationReflectionHelper verification:
    # elements are `(op, ldc_class_or_None, ldc_str_or_None)`.
    bb_history: list[tuple[int, str | None, str | None]] = []
    while pc < n:
        op = code[pc]
        if pc in branch_target_pcs:
            bb_history.clear()
        if live_offsets is not None and pc not in live_offsets:
            # Dedicated-server dead-branch proof (Wave 5): bytecode unreachable on
            # dedicated server lowers to fail-closed `Insn::ClientOnlyTrap`.
            w_dead = _raw_jvm_insn_len(code, pc)
            if w_dead is None:
                raise ClassParseError(f"truncated dead opcode 0x{op:02x} at {pc}")
            client_traps += 1
            last_ldc_class = None
            last_ldc_string = None
            prev_was_dist_client = False
            bb_history.clear()
            pc += w_dead
            continue

        if op in _CONDITIONAL_BRANCH_OPCODES:
            saw_branch = True
            last_ldc_class = None
            last_ldc_string = None
        elif op not in (0x12, 0x13, 0xb8):
            last_ldc_class = None
            if op not in (0x01, 0x03, 0x04):
                last_ldc_string = None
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
            prev_was_dist_client = False
            bb_history.clear()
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
            prev_was_dist_client = False
            bb_history.clear()
            pc = off + 8 + npairs * 8
            continue
        if op == 0xc4:  # wide
            if pc + 1 >= n:
                raise ClassParseError(f"truncated wide at {pc}")
            sub = code[pc + 1]
            prev_was_dist_client = False
            bb_history.append((op, None, None))
            pc += 6 if sub == 0x84 else 4
            continue

        oplen = OPCODE_OPERAND_LEN.get(op, 0)
        if pc + 1 + oplen > n:
            raise ClassParseError(f"truncated opcode 0x{op:02x} at {pc}")

        cur_ldc_cls: str | None = None
        cur_ldc_str: str | None = None
        cur_is_dist_client = False

        if op in (0x12, 0x13):  # ldc, ldc_w
            idx = code[pc + 1] if op == 0x12 else struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            if 0 < idx < len(parsed.cp) and parsed.cp[idx] is not None and parsed.cp[idx][0] == CP_CLASS:
                target = _cp_class_name(parsed.cp, idx)
                last_ldc_class = target
                last_ldc_string = None
                cur_ldc_cls = target
                base = _strip_array_base_class(target)
                if (
                    base is not None
                    and base != "java/lang/Class"
                    and base not in _SAFE_GRANULAR_CONSTRUCTIBLE_OWNERS
                    and not _is_client_only_owner(base, client_classes)
                    and not _is_datagen_only_owner(base, datagen_classes)
                ):
                    sec = _classify_symbol_security(base)
                    if sec:
                        blockers.append(sec)
            elif 0 < idx < len(parsed.cp) and parsed.cp[idx] is not None and parsed.cp[idx][0] == CP_STRING:
                last_ldc_class = None
                last_ldc_string = _cp_utf8(parsed.cp, parsed.cp[idx][1])
                cur_ldc_str = last_ldc_string
            else:
                last_ldc_class = None
                last_ldc_string = None
        elif op in (0xb2, 0xb3, 0xb4, 0xb5):  # field access
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            owner, fname, fdesc = _cp_member_ref(parsed.cp, idx)
            owner = _canon_shaded_guava(owner)
            if (
                op == 0xb2
                and owner in ("net/neoforged/api/distmarker/Dist", "net/minecraftforge/api/distmarker/Dist")
                and fname == "CLIENT"
            ):
                cur_is_dist_client = True
            if _is_client_only_owner(owner, client_classes) or (
                _is_datagen_only_owner(owner, datagen_classes)
                and not (op == 0xb2 and owner in pool_classes)
            ):
                client_only_pcs[pc] = owner
            elif op == 0xb2 and (
                (owner, fname, fdesc) in PURE_STATIC_CONST_FIELDS
                or (
                    owner == "net/minecraft/util/datafix/fixes/References"
                    and fdesc == "Lcom/mojang/datafixers/DSL$TypeReference;"
                )
            ):
                pass
            elif op in (0xb4, 0xb5) and owner == "java/awt/Point" and fname in ("x", "y") and fdesc == "I":
                pass
            else:
                sec = _classify_symbol_security(owner)
                if sec:
                    blockers.append(sec)
                elif _is_absent_optional_dep_owner(
                    owner,
                    pool_classes,
                    policy,
                    absent_dep_classes,
                    closed_world_optional_deps,
                ):
                    absent_dep_pcs[pc] = owner
                elif owner == parsed.this_class:
                    pass
                elif owner in pool_classes:
                    pool_clinit_deps.add(owner)
                else:
                    surface_has_field = policy.allows_surface_field(owner, fname, fdesc)
                    surface_has_public_field = (
                        op == 0xb5
                        and (
                            (
                                policy.is_backed_mutable_surface_owner(owner)
                                and policy.allows_surface_field(owner, fname, fdesc, allow_at=False)
                            )
                            or _is_safe_constant_private_field(owner, fname, True, policy)
                        )
                    )
                    if not (
                        (
                            op == 0xb2
                            and owner in policy.safe_owners
                            and (owner not in policy.strict_method_owners or surface_has_field)
                        )
                        or (op == 0xb4 and (owner, fname, fdesc) in HOST_READONLY_FIELDS)
                        or (op == 0xb4 and surface_has_field)
                        or surface_has_public_field
                    ):
                        blockers.append(f"foreign_field_access:{owner}.{fname}")
        elif op in (0xb6, 0xb7, 0xb8, 0xb9):  # invoke*
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            owner, mname, mdesc = _cp_member_ref(parsed.cp, idx)
            owner = _canon_shaded_guava(owner)
            if (
                op == 0xb8
                and owner
                in (
                    "net/neoforged/fml/util/ObfuscationReflectionHelper",
                    "net/minecraftforge/fml/util/ObfuscationReflectionHelper",
                )
                and (
                    (mname == "getPrivateValue" and mdesc == "(Ljava/lang/Class;Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/Object;")
                    or (mname == "setPrivateValue" and mdesc == "(Ljava/lang/Class;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/String;)V")
                )
            ):
                # 1:1 mirror of `verify_constant_obf_reflection`: ONLY compile-time
                # constant `Class` + `String` targeting an allowlisted safe field is accepted.
                is_write = mname == "setPrivateValue"
                fld_name = bb_history[-1][2] if bb_history else None
                tgt_cls: str | None = None
                if fld_name is not None:
                    for h_op, h_cls, _h_str in reversed(bb_history[-17:-1]):
                        if h_cls is not None:
                            tgt_cls = h_cls
                            break
                        if h_op in _CONDITIONAL_BRANCH_OPCODES or h_op in (0xa7, 0xc8, 0xac, 0xad, 0xae, 0xaf, 0xb0, 0xb1, 0xbf):
                            break
                if tgt_cls is not None and fld_name is not None and _is_safe_constant_private_field(tgt_cls, fld_name, is_write, policy):
                    used_arena = True
                else:
                    blockers.append("reflection")
                last_ldc_string = None
                last_ldc_class = None
            elif (
                op == 0xb8
                and owner == "java/lang/Class"
                and mname == "forName"
                and mdesc
                in (
                    "(Ljava/lang/String;)Ljava/lang/Class;",
                    "(Ljava/lang/String;ZLjava/lang/ClassLoader;)Ljava/lang/Class;",
                )
            ):
                # Closed-pool static constant `Class.forName("...")` (1:1 mirror of
                # `RuntimeStdOp::ClassForName1` / `ClassForName3`): ONLY compile-time
                # constant non-forbidden class literals are accepted; dynamic names or
                # forbidden security targets fail closed with `"reflection"`.
                if last_ldc_string is None:
                    blockers.append("reflection")
                else:
                    target_internal = last_ldc_string.replace(".", "/")
                    base = _strip_array_base_class(target_internal)
                    if base is not None and _classify_symbol_security(base) is not None:
                        blockers.append("reflection")
                    else:
                        used_arena = True
                last_ldc_string = None
                last_ldc_class = None
            elif (
                op == 0xb8
                and owner == "java/util/ServiceLoader"
                and mname == "load"
                and mdesc
                in (
                    "(Ljava/lang/Class;)Ljava/util/ServiceLoader;",
                    "(Ljava/lang/Class;Ljava/lang/ClassLoader;)Ljava/util/ServiceLoader;",
                )
            ):
                svc_tgt = last_ldc_class or "*"
                service_loader_targets.add(svc_tgt)
                service_loader_sites.append((pc, svc_tgt))
                used_arena = True
                last_ldc_class = None
            elif owner.startswith("["):
                if mname in ("clone", "equals", "hashCode", "toString", "getClass"):
                    used_arena = True
                else:
                    blockers.append(f"unmapped_symbol:{owner}.{mname}")
            elif _is_client_only_owner(owner, client_classes) or _is_datagen_only_owner(owner, datagen_classes):
                client_only_pcs[pc] = owner
            elif _is_safe_granular_call(op == 0xb8, owner, mname, mdesc):
                used_arena = True
            elif op == 0xb7 and mname == "<init>" and _canon_shaded_guava(owner) in BUILTIN_ARENA_CONSTRUCTORS:
                if _canon_shaded_guava_desc(mdesc) in BUILTIN_ARENA_CONSTRUCTORS[_canon_shaded_guava(owner)]:
                    used_arena = True
                else:
                    blockers.append(f"unmapped_symbol:{owner}.{mname}")
            else:
                sec = _classify_symbol_security(owner)
                if sec:
                    blockers.append(sec)
                elif op == 0xb7 and mname == "<init>" and (
                    (
                        owner
                        in (
                            "java/lang/Object",
                            "java/lang/Record",
                            "java/util/AbstractCollection",
                            "java/util/AbstractList",
                            "java/util/AbstractSequentialList",
                            "java/util/AbstractSet",
                            "java/util/AbstractMap",
                            "java/util/AbstractQueue",
                        )
                        and mdesc == "()V"
                    )
                    or (owner == "java/lang/Enum" and mdesc == "(Ljava/lang/String;I)V")
                    or (owner == "kotlin/jvm/internal/Lambda" and mdesc == "(I)V")
                ):
                    pass
                elif op == 0xb7 and mname == "<init>" and owner in (ARENA_VALUE_CLASSES | policy.arena_constructible_classes):
                    if owner in policy.strict_method_owners and not policy.allows_surface_method(
                        owner, mname, mdesc
                    ):
                        blockers.append(f"unmapped_symbol:{owner}.{mname}")
                    else:
                        used_arena = True
                elif _is_pure_jdk_intrinsic(op == 0xb8, owner, mname, mdesc):
                    used_arena = used_arena or owner in (
                        _COLLECTION_OWNERS
                        | _MAP_OWNERS
                        | _SAFE_PURE_JDK_LEAF_OWNERS
                        | {
                            "java/lang/StringBuilder",
                            "java/util/Optional",
                            "java/util/Collections",
                            "java/util/Arrays",
                            "java/util/EnumSet",
                            "java/util/stream/Stream",
                            "java/util/stream/IntStream",
                            "java/util/stream/LongStream",
                            "java/util/stream/DoubleStream",
                            "java/util/stream/Collectors",
                            "org/slf4j/LoggerFactory",
                            "org/slf4j/Logger",
                            "org/apache/logging/log4j/LogManager",
                            "org/apache/logging/log4j/Logger",
                            "org/apache/logging/log4j/message/MessageFactory",
                            "org/apache/logging/log4j/message/Message",
                            "com/mojang/logging/LogUtils",
                            "org/spongepowered/asm/mixin/injection/callback/CallbackInfo",
                            "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                            "com/mojang/serialization/DataResult",
                            "com/mojang/serialization/Codec",
                            "com/mojang/serialization/MapCodec",
                            "com/mojang/serialization/codecs/RecordCodecBuilder",
                            "com/google/gson/Gson",
                            "com/google/gson/GsonBuilder",
                            "java/util/concurrent/CompletableFuture",
                            "java/util/concurrent/CompletionStage",
                            "java/util/concurrent/Future",
                            "java/util/concurrent/locks/Lock",
                            "java/util/concurrent/locks/ReentrantLock",
                            "java/util/concurrent/locks/ReadWriteLock",
                            "java/util/concurrent/locks/ReentrantReadWriteLock",
                            "java/util/concurrent/locks/StampedLock",
                            "java/awt/Color",
                            "java/text/NumberFormat",
                            "java/text/DecimalFormat",
                            "java/text/DateFormat",
                            "java/text/SimpleDateFormat",
                            "java/util/Date",
                            "java/lang/Thread",
                            "java/lang/StackTraceElement",
                            "java/util/ResourceBundle",
                            "com/google/common/util/concurrent/AtomicDouble",
                            "java/net/URI",
                            "org/objectweb/asm/Type",
                        }
                    )
                elif op in (0xb6, 0xb9) and (owner, mname, mdesc) in ALLOWLISTED_SAM_METHODS:
                    pass
                elif owner == parsed.this_class or owner in pool_classes:
                    if owner in absent_dep_classes:
                        absent_dep_pcs[pc] = owner
                    else:
                        call_target = (owner, f"{mname}{mdesc}")
                        pool_call_sites.append((pc, owner, f"{mname}{mdesc}"))
                        if saw_branch:
                            guarded_pool_calls.add(call_target)
                        else:
                            pool_calls.add(call_target)
                        if owner != parsed.this_class:
                            pool_clinit_deps.add(owner)
                elif policy.allows_surface_method(owner, mname, mdesc):
                    pass
                elif _is_absent_optional_dep_owner(
                    owner,
                    pool_classes,
                    policy,
                    absent_dep_classes,
                    closed_world_optional_deps,
                ):
                    absent_dep_pcs[pc] = owner
                else:
                    blockers.append(f"unmapped_symbol:{owner}.{mname}")
        elif op == 0xba:  # invokedynamic
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            if op in policy.allowed_opcodes:
                # 1:1 mirror of `is_dead_client_dist_executor_lambda`:
                # `getstatic Dist.CLIENT` -> `invokedynamic` -> `invokestatic DistExecutor.*RunWhenOn`.
                is_dead_dist_exec_lambda = False
                nxt_pc = pc + 1 + oplen
                if prev_was_dist_client and nxt_pc + 2 < n and code[nxt_pc] == 0xb8:
                    nxt_idx = struct.unpack(">H", code[nxt_pc + 1 : nxt_pc + 3])[0]
                    try:
                        n_owner, n_name, n_desc = _cp_member_ref(parsed.cp, nxt_idx)
                    except ClassParseError:
                        n_owner, n_name, n_desc = "", "", ""
                    if (
                        n_owner in ("net/minecraftforge/fml/DistExecutor", "net/neoforged/fml/DistExecutor")
                        and n_name in ("unsafeRunWhenOn", "safeRunWhenOn", "runWhenOn")
                        and n_desc
                        in (
                            "(Lnet/minecraftforge/api/distmarker/Dist;Ljava/util/function/Supplier;)V",
                            "(Lnet/neoforged/api/distmarker/Dist;Ljava/util/function/Supplier;)V",
                        )
                    ):
                        is_dead_dist_exec_lambda = True
                if is_dead_dist_exec_lambda:
                    client_traps += 1
                else:
                    before_sites = len(pool_call_sites)
                    indy_blocker, indy_traps = _validate_invokedynamic(
                        parsed,
                        idx,
                        pool_classes,
                        policy,
                        pool_calls_out=guarded_pool_calls,
                        pool_clinit_out=pool_clinit_deps,
                        client_classes=client_classes,
                        datagen_classes=datagen_classes,
                        saw_branch=saw_branch,
                        pool_call_sites_out=pool_call_sites,
                        pc=pc,
                        absent_dep_classes=absent_dep_classes,
                        closed_world_optional_deps=closed_world_optional_deps,
                        absent_dep_pcs_out=absent_dep_pcs,
                        client_only_pcs_out=client_only_pcs,
                    )
                    if len(pool_call_sites) > before_sites:
                        lambda_capture_pcs.add(pc)
                    client_traps += indy_traps
                    if indy_blocker is not None:
                        blockers.append(indy_blocker)
        elif op == 0xbb:  # new
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            owner = _canon_shaded_guava(_cp_class_name(parsed.cp, idx))
            if _is_client_only_owner(owner, client_classes) or _is_datagen_only_owner(owner, datagen_classes):
                client_only_pcs[pc] = owner
            elif owner in _SAFE_GRANULAR_CONSTRUCTIBLE_OWNERS and owner in BUILTIN_ARENA_CONSTRUCTORS:
                used_arena = True
            else:
                sec = _classify_symbol_security(owner)
                if sec:
                    blockers.append(sec)
                elif owner in (ARENA_VALUE_CLASSES | policy.arena_constructible_classes):
                    used_arena = True
                elif owner == parsed.this_class or owner in pool_classes:
                    if owner in absent_dep_classes:
                        absent_dep_pcs[pc] = owner
                    else:
                        # Bounded Multi-Class Closure VM (`NewPoolObject`, Slice 2 parity)
                        used_arena = True
                        if owner != parsed.this_class:
                            pool_clinit_deps.add(owner)
                elif _is_absent_optional_dep_owner(
                    owner,
                    pool_classes,
                    policy,
                    absent_dep_classes,
                    closed_world_optional_deps,
                ):
                    absent_dep_pcs[pc] = owner
                else:
                    blockers.append(f"object_allocation:{owner}")
        elif op in (0xbc, 0xc5):  # newarray, multianewarray
            used_arena = True
            if op == 0xc5:
                idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
                target = _cp_class_name(parsed.cp, idx)
                base = _strip_array_base_class(target)
                if (
                    base is not None
                    and not _is_safe_type_check_target(base)
                    and not _is_client_only_owner(base, client_classes)
                    and not _is_datagen_only_owner(base, datagen_classes)
                ):
                    sec = _classify_symbol_security(base)
                    if sec:
                        blockers.append(sec)
        elif op in (0xbd, 0xc0, 0xc1):  # anewarray, checkcast, instanceof
            if op == 0xbd:
                used_arena = True
            idx = struct.unpack(">H", code[pc + 1 : pc + 3])[0]
            target = _cp_class_name(parsed.cp, idx)
            base = _strip_array_base_class(target)
            if (
                base is not None
                and not _is_safe_type_check_target(base)
                and not _is_client_only_owner(base, client_classes)
                and not _is_datagen_only_owner(base, datagen_classes)
            ):
                sec = _classify_symbol_security(base)
                if sec:
                    blockers.append(sec)

        prev_was_dist_client = cur_is_dist_client
        if op in _CONDITIONAL_BRANCH_OPCODES or op in (0xa7, 0xc8, 0xac, 0xad, 0xae, 0xaf, 0xb0, 0xb1, 0xbf):
            bb_history.clear()
        else:
            bb_history.append((op, cur_ldc_cls, cur_ldc_str))
            if len(bb_history) > 20:
                bb_history.pop(0)
        pc += 1 + oplen

    frozen_live = frozenset(live_offsets) if live_offsets is not None else None
    if client_only_pcs:
        if _has_clean_path_to_return(code, frozen_live, set(client_only_pcs)):
            client_traps += len(client_only_pcs)
        else:
            first_cli_owner = next(iter(client_only_pcs.values()))
            blockers.append(f"client_only_unconditional:{first_cli_owner}")
    if blockers:
        seen: set[str] = set()
        unique = [b for b in blockers if not (b in seen or seen.add(b))]
        return _MethodScanFacts(
            TIER3_MINIMAL_JVM,
            unique,
            used_arena,
            client_traps,
            pool_calls,
            pool_clinit_deps,
            service_loader_targets,
            guarded_pool_calls,
            pool_call_sites,
            frozenset(lambda_capture_pcs),
            service_loader_sites,
            absent_dep_pcs,
            client_only_pcs,
            frozen_live,
            False,
            len(absent_dep_pcs),
        )
    return _MethodScanFacts(
        TIER2_ZERO_JVM_WASM,
        [],
        used_arena,
        client_traps,
        pool_calls,
        pool_clinit_deps,
        service_loader_targets,
        guarded_pool_calls,
        pool_call_sites,
        frozenset(lambda_capture_pcs),
        service_loader_sites,
        absent_dep_pcs,
        client_only_pcs,
        frozen_live,
        False,
        len(absent_dep_pcs),
    )


def _scan_method(
    parsed: ParsedClass,
    method: ParsedMethod,
    mod_classes: set[str],
    policy: Tier2Policy,
) -> tuple[str, list[str], bool]:
    """Classify one method -> (tier, blockers, used_arena_value_object)."""
    facts = _scan_method_detailed(parsed, method, mod_classes, policy)
    return (facts.tier, facts.blockers, facts.used_arena)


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
) -> tuple[bool, set[str], bool]:
    """Mirror `ecosystem_compat.rs` / `auto_adapter.rs` authoritative client-only detection.

    Returns `(is_client_only_jar, client_only_mixin_internal_classes, has_common_mixins)`.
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

    return is_client_only_jar, client_mixins - common_mixins, common_mixins


@dataclass
class _ExtractedJarBundle:
    jar_path: Path
    is_client_only_jar: bool
    client_only_mixins: set[str]
    common_mixins: set[str]
    own_classes: list[tuple[str, ParsedClass]]
    embedded_classes: list[ParsedClass]
    embedded_jar_count: int
    parse_errors: list[dict[str, str]]
    data_entries: int
    asset_entries: int
    has_neoforge_toml: bool
    has_fabric_json: bool
    service_providers: dict[str, list[str]] = field(default_factory=dict)


def _parse_service_manifest(raw: bytes) -> list[str]:
    out: list[str] = []
    for line in raw.decode("utf-8", errors="replace").splitlines():
        cleaned = line.split("#", 1)[0].strip()
        if not cleaned:
            continue
        internal = cleaned.replace(".", "/")
        if internal not in out and len(out) < 64:
            out.append(internal)
    return out


def _read_nested_jarjar(
    zf: zipfile.ZipFile,
    embedded_out: list[ParsedClass],
    embedded_client_out: set[str],
    services_out: dict[str, list[str]],
    state: dict[str, int],
    depth: int = 0,
) -> None:
    """Recursively unpack bounded Jar-in-Jar archives (`META-INF/jarjar/`, `META-INF/jars/`)."""
    if depth >= MAX_JARJAR_DEPTH:
        return
    for info in zf.infolist():
        name = info.filename
        if not name.endswith(".jar"):
            continue
        if not (name.startswith("META-INF/jarjar/") or name.startswith("META-INF/jars/")):
            continue
        if state["jars"] >= MAX_JARJAR_ENTRIES:
            return
        if info.file_size <= 0 or state["bytes"] + info.file_size > MAX_JARJAR_BYTES:
            continue
        try:
            raw_jar = zf.read(info)
        except Exception:
            continue
        state["jars"] += 1
        state["bytes"] += len(raw_jar)
        try:
            with zipfile.ZipFile(io.BytesIO(raw_jar), "r") as inner_zf:
                inner_client_jar, inner_client_mixins, _ = _detect_client_only_metadata(inner_zf)
                embedded_client_out.update(inner_client_mixins)
                for inner_info in inner_zf.infolist():
                    iname = inner_info.filename
                    if iname.startswith("META-INF/services/") and not iname.endswith("/"):
                        svc = iname[len("META-INF/services/") :].strip().replace(".", "/")
                        if svc and "/" in svc and inner_info.file_size <= 65536:
                            slot = services_out.setdefault(svc, [])
                            for impl in _parse_service_manifest(inner_zf.read(inner_info)):
                                if impl not in slot and len(slot) < 64:
                                    slot.append(impl)
                        continue
                    if not iname.endswith(".class") or iname.startswith("META-INF/versions/"):
                        continue
                    try:
                        parsed = parse_class_bytes(inner_zf.read(inner_info))
                    except ClassParseError:
                        continue
                    embedded_out.append(parsed)
                    if inner_client_jar:
                        embedded_client_out.add(parsed.this_class)
                _read_nested_jarjar(
                    inner_zf, embedded_out, embedded_client_out, services_out, state, depth + 1
                )
        except zipfile.BadZipFile:
            continue


def _extract_jar_bundle(jar_path: Path) -> tuple[_ExtractedJarBundle, set[str]]:
    own_classes: list[tuple[str, ParsedClass]] = []
    embedded_classes: list[ParsedClass] = []
    embedded_client_classes: set[str] = set()
    service_providers: dict[str, list[str]] = {}
    parse_errors: list[dict[str, str]] = []
    data_entries = 0
    asset_entries = 0
    has_neoforge_toml = False
    has_fabric_json = False
    jarjar_state = {"jars": 0, "bytes": 0}

    with zipfile.ZipFile(jar_path, "r") as zf:
        is_client_only_jar, client_only_mixins, common_mixins = _detect_client_only_metadata(zf)
        has_common_mixins = bool(common_mixins)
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
            elif name.startswith("META-INF/services/") and not name.endswith("/"):
                svc = name[len("META-INF/services/") :].strip().replace(".", "/")
                if svc and "/" in svc and info.file_size <= 65536:
                    slot = service_providers.setdefault(svc, [])
                    for impl in _parse_service_manifest(zf.read(info)):
                        if impl not in slot and len(slot) < 64:
                            slot.append(impl)
                continue
            if not name.endswith(".class") or name.startswith("META-INF/versions/"):
                continue
            raw_bytes = zf.read(info)
            try:
                parsed = parse_class_bytes(raw_bytes)
                own_classes.append((name, parsed))
            except ClassParseError as exc:
                parse_errors.append({"entry": name, "error": str(exc)})
        _read_nested_jarjar(
            zf, embedded_classes, embedded_client_classes, service_providers, jarjar_state, 0
        )

    # Authoritative NeoForge whole-JAR client check: if EVERY `@Mod` entrypoint in the JAR
    # explicitly carries `@Mod(dist = Dist.CLIENT)` and the JAR declares ZERO common/server
    # mixins, FML never constructs any mod entrypoint on a dedicated server. Dual-side mods
    # carry at least one common `@Mod` class (or common mixins) and stay common.
    if not is_client_only_jar and not has_common_mixins and own_classes:
        mod_entries = [
            p for _, p in own_classes if "Lnet/neoforged/fml/common/Mod;" in p.annotations
        ]
        if mod_entries and all(
            "Lnet/neoforged/api/distmarker/OnlyIn;" in p.annotations for p in mod_entries
        ):
            is_client_only_jar = True

    bundle = _ExtractedJarBundle(
        jar_path=jar_path,
        is_client_only_jar=is_client_only_jar,
        client_only_mixins=client_only_mixins,
        common_mixins=common_mixins,
        own_classes=own_classes,
        embedded_classes=embedded_classes,
        embedded_jar_count=jarjar_state["jars"],
        parse_errors=parse_errors,
        data_entries=data_entries,
        asset_entries=asset_entries,
        has_neoforge_toml=has_neoforge_toml,
        has_fabric_json=has_fabric_json,
        service_providers=service_providers,
    )
    return bundle, embedded_client_classes


@dataclass
class _ClosureAnalysis:
    client_classes: set[str]
    datagen_classes: set[str]
    method_facts: dict[tuple[str, str], _MethodScanFacts]
    tainted_methods: dict[tuple[str, str], list[str]]  # (cls, sig) -> blockers (direct + transitive)
    absent_dep_classes: set[str] = field(default_factory=set)
    cold_deopt_traps: dict[tuple[str, str], int] = field(default_factory=dict)
    absent_dep_traps: dict[tuple[str, str], int] = field(default_factory=dict)


def _analyze_closure(
    bundles: list[_ExtractedJarBundle],
    extra_client_seed: set[str],
    policy: Tier2Policy,
    closed_world_optional_deps: bool | None = None,
) -> _ClosureAnalysis:
    """Method-level transitive closure across JAR(s) + Jar-in-Jar + surface (Step B Pillars 1–3).

    1. Builds unified class pool (`pool_by_name`) and inheritance graph (`super_class`
       + `interfaces` + `policy.surface_hierarchy`).
    2. Computes JVMS transitive Client-only, Datagen, and (Pillar 2) Absent Optional-Dep /
       Cross-Loader Fabric Intermediary unloadability sets (`NoClassDefFoundError`, §5.3.5).
    3. Scans every concrete method locally for direct blockers, pool call sites, and
       absent-dep / client-only traps.
    4. Runs Pillar 1 CFG-proven cold-branch deoptimization (`Insn::Tier3CallTrap`) fixed point
       1:1 with `VerifiedClassPool::verify_method_hybrid` (direct security blockers NEVER trap;
       only pool/lambda/ServiceLoader calls with a CFG-proven clean server path to `*return`
       deopt via `Tier3CallTrap`).
    5. Runs Pillar 3 closed-world JVMS client-only reachability fixed point (all-client `<init>`
       including abstract bases + exclusive client-only reachability with dynamic-name guard).
    """
    pool_by_name: dict[str, ParsedClass] = {}
    client_classes: set[str] = set(extra_client_seed) | set(policy.surface_client_only_classes)
    datagen_classes: set[str] = set()
    absent_dep_classes: set[str] = set()

    if closed_world_optional_deps is None:
        closed_world = bool(policy.surface_all_classes) and (
            len(bundles) > 1 or any(b.has_neoforge_toml or b.has_fabric_json for b in bundles)
        )
    else:
        closed_world = closed_world_optional_deps

    for bundle in bundles:
        for _, p in bundle.own_classes:
            pool_by_name.setdefault(p.this_class, p)
            if (
                bundle.is_client_only_jar
                or p.this_class in bundle.client_only_mixins
                or p.this_class.split("$", 1)[0] in bundle.client_only_mixins
                or _is_client_only_owner(p.this_class)
                or any(a in CLIENT_ONLY_ANNOTATIONS for a in p.annotations)
            ):
                client_classes.add(p.this_class)
            if _is_datagen_only_owner(p.this_class):
                datagen_classes.add(p.this_class)
            if _is_fabric_intermediary_class(p.this_class):
                absent_dep_classes.add(p.this_class)
        for p in bundle.embedded_classes:
            pool_by_name.setdefault(p.this_class, p)
            if (
                _is_client_only_owner(p.this_class)
                or any(a in CLIENT_ONLY_ANNOTATIONS for a in p.annotations)
            ):
                client_classes.add(p.this_class)
            if _is_datagen_only_owner(p.this_class):
                datagen_classes.add(p.this_class)
            if _is_fabric_intermediary_class(p.this_class):
                absent_dep_classes.add(p.this_class)

    pool_classes = set(pool_by_name.keys())
    all_common_mixins: set[str] = set()
    for b in bundles:
        all_common_mixins.update(b.common_mixins)

    # Step 1: JVMS transitive Client-only, Datagen, and Absent Optional-Dep (§5.3.5) closure.
    def parents_of(cname: str) -> Iterable[str]:
        p = pool_by_name.get(cname)
        if p is not None:
            if p.super_class:
                yield p.super_class
            yield from p.interfaces
        sup, ifaces = policy.surface_hierarchy.get(cname, (None, ()))
        if sup:
            yield sup
        yield from ifaces

    def _is_absent_owner(owner: str) -> bool:
        return _is_absent_optional_dep_owner(
            owner,
            pool_classes,
            policy,
            absent_dep_classes,
            closed_world,
        )

    changed = True
    while changed:
        changed = False
        for cname, p in pool_by_name.items():
            if cname not in client_classes:
                # 1. JVMS §5.3.5 super_class / interface inheritance
                if any(_is_client_only_owner(par, client_classes) for par in parents_of(cname)):
                    client_classes.add(cname)
                    changed = True
                    continue
                # 2. `@Mixin` whose declared target classes are ALL client-only
                if p.mixin_targets and all(_is_client_only_owner(t, client_classes) for t in p.mixin_targets):
                    client_classes.add(cname)
                    changed = True
                    continue
                # 3. Standalone concrete helper class (`super_class` is Object/Record,
                #    no `<clinit>`) whose EVERY non-`<init>` method descriptor directly
                #    mentions a client-only type.
                non_init = [m for m in p.methods if m.name not in ("<init>", "<clinit>")]
                has_clinit = any(m.name == "<clinit>" for m in p.methods)
                if (
                    (p.access_flags & ACC_INTERFACE) == 0
                    and p.super_class in ("", "java/lang/Object", "java/lang/Record")
                    and non_init
                    and not has_clinit
                    and all(
                        any(_is_client_only_owner(t, client_classes) for t in _extract_descriptor_types(m.descriptor))
                        for m in non_init
                    )
                ):
                    client_classes.add(cname)
                    changed = True
                    continue
                # 3b. Pure standalone `@EventBusSubscriber(Dist.CLIENT)` listener class
                if (
                    "__MEGU_CLIENT_EVENT_SUBSCRIBER__" in p.annotations
                    and (p.access_flags & ACC_INTERFACE) == 0
                    and p.super_class in ("", "java/lang/Object")
                    and non_init
                    and all(
                        any(a in _SUBSCRIBE_EVENT_ANNOTATIONS or a in CLIENT_ONLY_ANNOTATIONS for a in m.annotations)
                        or any(_is_client_only_owner(t, client_classes) for t in _extract_descriptor_types(m.descriptor))
                        for m in non_init
                    )
                ):
                    client_classes.add(cname)
                    changed = True
                    continue
                # 3c. Pure client-only static holder class
                non_synthetic_fields = [
                    (fl, fn, fd)
                    for fl, fn, fd in p.declared_fields
                    if (fl & 0x1000) == 0
                ]
                has_server_interface = any(
                    ifc in policy.safe_owners and not _is_client_only_owner(ifc, client_classes)
                    for ifc in p.interfaces
                )
                if (
                    (p.access_flags & ACC_INTERFACE) == 0
                    and p.super_class in ("", "java/lang/Object", "java/lang/Record")
                    and not has_server_interface
                    and non_synthetic_fields
                    and all(
                        any(_is_client_only_owner(t, client_classes) for t in _extract_descriptor_types(fd))
                        for _, _, fd in non_synthetic_fields
                    )
                    and all(
                        any(_is_client_only_owner(t, client_classes) for t in _extract_descriptor_types(m.descriptor))
                        for m in non_init
                    )
                ):
                    client_classes.add(cname)
                    changed = True
                    continue
                # 4. Inner / anonymous / lambda helper class whose enclosing outer class
                #    is already authoritatively client-only
                if "$" in cname:
                    outer = cname.rsplit("$", 1)[0]
                    has_server_parent = any(
                        par in policy.safe_owners
                        and not _is_client_only_owner(par, client_classes)
                        and par not in ("java/lang/Object", "java/lang/Record")
                        for par in parents_of(cname)
                    )
                    if outer in client_classes and not has_server_parent:
                        client_classes.add(cname)
                        changed = True
                        continue
            if cname not in datagen_classes and cname not in client_classes:
                has_server_static_fields = any(
                    (fl & 0x0008) != 0
                    and (fl & 0x1000) == 0
                    and not any(_is_datagen_only_owner(t, datagen_classes) for t in _extract_descriptor_types(fd))
                    and not any(_is_client_only_owner(t, client_classes) for t in _extract_descriptor_types(fd))
                    for fl, _, fd in p.declared_fields
                )
                if (
                    any(_is_datagen_only_owner(par, datagen_classes) for par in parents_of(cname))
                    and not (
                        "net/minecraft/data/DataProvider" in p.interfaces
                        and has_server_static_fields
                    )
                ):
                    datagen_classes.add(cname)
                    changed = True
                    continue
            # Pillar 2: JVMS §5.3.5 absent optional-mod / cross-loader Fabric intermediary unloadability
            if cname not in absent_dep_classes and cname not in client_classes and cname not in datagen_classes:
                direct_parents = [par for par in (p.super_class, *p.interfaces) if par]
                if any(_is_absent_owner(par) for par in direct_parents):
                    absent_dep_classes.add(cname)
                    changed = True
                    continue
                if p.mixin_targets and all(_is_absent_owner(t) for t in p.mixin_targets):
                    absent_dep_classes.add(cname)
                    changed = True
                    continue
                non_init = [m for m in p.methods if m.name not in ("<init>", "<clinit>")]
                has_clinit = any(m.name == "<clinit>" for m in p.methods)
                if (
                    (p.access_flags & ACC_INTERFACE) == 0
                    and p.super_class in ("", "java/lang/Object", "java/lang/Record")
                    and non_init
                    and not has_clinit
                    and all(
                        any(_is_absent_owner(t) for t in _extract_descriptor_types(m.descriptor))
                        for m in non_init
                    )
                ):
                    absent_dep_classes.add(cname)
                    changed = True
                    continue
                if "$" in cname:
                    outer = cname.rsplit("$", 1)[0]
                    has_live_server_parent = any(
                        par in policy.safe_owners
                        and not _is_client_only_owner(par, client_classes)
                        and not _is_absent_owner(par)
                        and par not in ("java/lang/Object", "java/lang/Record")
                        for par in parents_of(cname)
                    )
                    if outer in absent_dep_classes and not has_live_server_parent:
                        absent_dep_classes.add(cname)
                        changed = True
                        continue

    # Build subtype index & method index on `pool_by_name`
    subtypes: dict[str, list[str]] = {}
    methods_by_class: dict[str, dict[str, ParsedMethod]] = {}
    for cname, p in pool_by_name.items():
        methods_by_class[cname] = {f"{m.name}{m.descriptor}": m for m in p.methods}
        if "Lorg/spongepowered/asm/mixin/Mixin;" in p.annotations:
            continue
        if p.super_class and p.super_class in pool_by_name:
            subtypes.setdefault(p.super_class, []).append(cname)
        for ifc in p.interfaces:
            if ifc in pool_by_name:
                subtypes.setdefault(ifc, []).append(cname)

    # Step 2: Local per-method bytecode scan for every live pool class
    method_facts: dict[tuple[str, str], _MethodScanFacts] = {}
    direct_blockers: dict[tuple[str, str], list[str]] = {}

    for cname, p in pool_by_name.items():
        if cname in client_classes or cname in datagen_classes or cname in absent_dep_classes:
            continue
        cls_anno_blockers = [
            f"unliftable_mixin:{UNLIFTABLE_MIXIN_ANNOTATIONS[a]}"
            for a in p.annotations
            if a in UNLIFTABLE_MIXIN_ANNOTATIONS
        ]
        for m in p.methods:
            sig = f"{m.name}{m.descriptor}"
            node = (cname, sig)
            facts = _scan_method_detailed(
                p,
                m,
                pool_classes,
                policy,
                client_classes,
                datagen_classes,
                absent_dep_classes,
                closed_world,
            )
            method_facts[node] = facts
            b_list = list(cls_anno_blockers) + list(facts.blockers)
            if b_list:
                direct_blockers[node] = b_list

    # Helper: resolve `(owner, sig)` upward inside `pool_by_name`
    resolve_cache: dict[tuple[str, str], tuple[str, ParsedMethod] | None] = {}

    def resolve_pool_up(owner: str, sig: str) -> tuple[str, ParsedMethod] | None:
        key = (owner, sig)
        if key in resolve_cache:
            return resolve_cache[key]
        visited: set[str] = set()
        q: deque[str] = deque([owner])
        found: tuple[str, ParsedMethod] | None = None
        while q:
            cur = q.popleft()
            if cur in visited:
                continue
            visited.add(cur)
            cmap = methods_by_class.get(cur)
            if cmap is None:
                continue
            m = cmap.get(sig)
            if m is not None:
                found = (cur, m)
                break
            p = pool_by_name[cur]
            if p.super_class in pool_by_name:
                q.append(p.super_class)
            for ifc in p.interfaces:
                if ifc in pool_by_name:
                    q.append(ifc)
        resolve_cache[key] = found
        return found

    # Helper: resolve downward concrete overrides for an abstract/interface pool method
    impls_cache: dict[tuple[str, str], list[tuple[str, str]]] = {}

    def pool_implementors(owner: str, sig: str) -> list[tuple[str, str]]:
        key = (owner, sig)
        if key in impls_cache:
            return impls_cache[key]
        visited: set[str] = set()
        q: deque[str] = deque(subtypes.get(owner, ()))
        out: list[tuple[str, str]] = []
        while q:
            cur = q.popleft()
            if cur in visited:
                continue
            visited.add(cur)
            if cur in client_classes or cur in datagen_classes or cur in absent_dep_classes:
                continue
            m = methods_by_class.get(cur, {}).get(sig)
            if m is not None and m.code is not None:
                out.append((cur, sig))
            for sub in subtypes.get(cur, ()):
                q.append(sub)
        impls_cache[key] = out
        return out

    # Step 3: Build forward + reverse dependency graph across pool methods, `<clinit>()V`,
    # polymorphic interfaces, and `ServiceLoader` providers.
    unguarded_rev_deps: dict[tuple[str, str], set[tuple[str, str]]] = {}
    client_clinit_rev_deps: dict[tuple[str, str], set[tuple[str, str]]] = {}
    same_class_clinit_callers: dict[tuple[str, str], set[tuple[str, str]]] = {}
    rev_call_sites: dict[tuple[str, str], set[tuple[str, str]]] = {}
    # Forward call-site map for Pillar 1 CFG-proven cold-branch deoptimization:
    # node -> list of (pc, kind, payload)
    #   kind == "concrete": payload is target_node (cls, sig)
    #   kind == "poly": payload is ikey (decl_cls, sig) with candidates in iface_impl_map[ikey]
    #   kind == "svc_exact": payload is list[target_node] (ALL providers must verify)
    node_forward_sites: dict[tuple[str, str], list[tuple[int, str, Any]]] = {}
    iface_callers: dict[tuple[str, str], set[tuple[str, str]]] = {}
    all_iface_callers: dict[tuple[str, str], set[tuple[str, str]]] = {}
    iface_impl_map: dict[tuple[str, str], list[tuple[str, str]]] = {}
    impl_to_ifaces: dict[tuple[str, str], list[tuple[str, str]]] = {}

    pool_service_providers: dict[str, list[str]] = {}
    class_bundle_services: dict[str, dict[str, list[str]]] = {}
    all_service_provider_impls: set[str] = set()
    for bundle in bundles:
        for svc, impls in bundle.service_providers.items():
            slot = pool_service_providers.setdefault(svc, [])
            for imp in impls:
                all_service_provider_impls.add(imp)
                if imp not in slot:
                    slot.append(imp)
        for _, p in bundle.own_classes:
            class_bundle_services.setdefault(p.this_class, bundle.service_providers)
        for p in bundle.embedded_classes:
            class_bundle_services.setdefault(p.this_class, bundle.service_providers)

    for (cname, sig), facts in method_facts.items():
        node = (cname, sig)
        # Same-class `<clinit>()V` dependency (JVMS §5.5 — unconditional!)
        if sig != "<clinit>()V" and "<clinit>()V" in methods_by_class.get(cname, {}):
            clinit_node = (cname, "<clinit>()V")
            unguarded_rev_deps.setdefault(clinit_node, set()).add(node)
            same_class_clinit_callers.setdefault(clinit_node, set()).add(node)
        unguarded_owners = {owner for owner, _ in facts.pool_calls}
        for dep_cls in facts.pool_clinit_deps:
            if "<clinit>()V" in methods_by_class.get(dep_cls, {}):
                is_guarded_clinit = dep_cls not in unguarded_owners and any(
                    owner == dep_cls for owner, _ in facts.guarded_pool_calls
                )
                if not is_guarded_clinit:
                    client_clinit_rev_deps.setdefault((dep_cls, "<clinit>()V"), set()).add(node)
        # ServiceLoader sites
        for sl_pc, svc_target in facts.service_loader_sites:
            if svc_target != "*":
                providers = pool_service_providers.get(svc_target)
                if not providers:
                    if svc_target not in pool_classes:
                        direct_blockers.setdefault(node, []).append(
                            "unmapped_symbol:java/util/ServiceLoader.load"
                        )
                    continue
                req_nodes: list[tuple[str, str]] = []
                for impl_cls in providers:
                    if impl_cls in client_classes or impl_cls in datagen_classes or impl_cls in absent_dep_classes:
                        continue
                    if impl_cls not in pool_classes or "<init>()V" not in methods_by_class.get(impl_cls, {}):
                        direct_blockers.setdefault(node, []).append(
                            "unmapped_symbol:java/util/ServiceLoader.load"
                        )
                        continue
                    init_n = (impl_cls, "<init>()V")
                    req_nodes.append(init_n)
                    unguarded_rev_deps.setdefault(init_n, set()).add(node)
                    rev_call_sites.setdefault(init_n, set()).add(node)
                    if "<clinit>()V" in methods_by_class.get(impl_cls, {}):
                        cl_n = (impl_cls, "<clinit>()V")
                        req_nodes.append(cl_n)
                        unguarded_rev_deps.setdefault(cl_n, set()).add(node)
                        rev_call_sites.setdefault(cl_n, set()).add(node)
                if req_nodes:
                    node_forward_sites.setdefault(node, []).append((sl_pc, "svc_exact", req_nodes))
            else:
                b_svcs = class_bundle_services.get(cname) or {}
                if not b_svcs:
                    direct_blockers.setdefault(node, []).append(
                        "unmapped_symbol:java/util/ServiceLoader.load"
                    )
                    continue
                svc_candidates: list[tuple[str, str]] = []
                for providers in b_svcs.values():
                    for impl_cls in providers:
                        if impl_cls in client_classes or impl_cls in datagen_classes or impl_cls in absent_dep_classes:
                            continue
                        if impl_cls in pool_classes and "<init>()V" in methods_by_class.get(impl_cls, {}):
                            svc_candidates.append((impl_cls, "<init>()V"))
                if not svc_candidates:
                    direct_blockers.setdefault(node, []).append(
                        "unmapped_symbol:java/util/ServiceLoader.load"
                    )
                    continue
                skey = (f"__service_loader__:{cname}", f"{sig}@{sl_pc}")
                iface_impl_map[skey] = svc_candidates
                for cand in svc_candidates:
                    impl_to_ifaces.setdefault(cand, []).append(skey)
                iface_callers.setdefault(skey, set()).add(node)
                all_iface_callers.setdefault(skey, set()).add(node)
                node_forward_sites.setdefault(node, []).append((sl_pc, "poly", skey))

        # Concrete & polymorphic pool call sites (with exact byte offsets for Pillar 1 CFG!)
        for call_pc, callee_owner, callee_sig in facts.pool_call_sites:
            if callee_owner in client_classes or callee_owner in datagen_classes:
                continue
            if callee_owner in absent_dep_classes:
                facts.absent_dep_pcs[call_pc] = callee_owner
                continue
            is_unguarded = (callee_owner, callee_sig) in facts.pool_calls
            resolved = resolve_pool_up(callee_owner, callee_sig)
            if resolved is not None:
                decl_cls, decl_m = resolved
                if decl_cls in client_classes or decl_cls in datagen_classes:
                    continue
                if decl_cls in absent_dep_classes:
                    facts.absent_dep_pcs[call_pc] = decl_cls
                    continue
                if decl_m.code is not None:
                    target = (decl_cls, callee_sig)
                    if target != node:
                        if is_unguarded:
                            unguarded_rev_deps.setdefault(target, set()).add(node)
                        rev_call_sites.setdefault(target, set()).add(node)
                        node_forward_sites.setdefault(node, []).append((call_pc, "concrete", target))
                else:
                    ikey = (decl_cls, callee_sig)
                    if is_unguarded:
                        iface_callers.setdefault(ikey, set()).add(node)
                    all_iface_callers.setdefault(ikey, set()).add(node)
                    if ikey not in iface_impl_map:
                        impls = pool_implementors(decl_cls, callee_sig)
                        iface_impl_map[ikey] = impls
                        for impl_node in impls:
                            impl_to_ifaces.setdefault(impl_node, []).append(ikey)
                    node_forward_sites.setdefault(node, []).append((call_pc, "poly", ikey))
            else:
                callee_p = pool_by_name.get(callee_owner)
                if callee_p is None:
                    continue
                mname, mdesc = callee_sig.split("(", 1)
                mdesc = "(" + mdesc
                inherited_ok = False
                visited_ext: set[str] = set()
                eq: deque[str] = deque([callee_owner])
                while eq:
                    cur = eq.popleft()
                    if cur in visited_ext:
                        continue
                    visited_ext.add(cur)
                    if cur not in pool_by_name:
                        if (
                            policy.allows_surface_method(cur, mname, mdesc)
                            or _is_pure_jdk_intrinsic(False, cur, mname, mdesc)
                            or _is_pure_jdk_intrinsic(True, cur, mname, mdesc)
                            or (cur, mname, mdesc) in ALLOWLISTED_SAM_METHODS
                            or (
                                cur in ("java/lang/Object", "java/lang/Record", "java/lang/Enum")
                                and mname in ("equals", "hashCode", "toString", "getClass", "clone", "name", "ordinal", "compareTo", "<init>")
                            )
                        ):
                            inherited_ok = True
                            break
                    for par in parents_of(cur):
                        eq.append(par)
                if not inherited_ok:
                    direct_blockers.setdefault(node, []).append(
                        f"unmapped_symbol:{callee_owner}.{mname}"
                    )

    # Step 4: Three-channel CFG-exact fixed-point taint propagation (Step B Pillars 1–3).
    # - Channel 1 (`hard_tainted`): real security / unmapped / unliftable_mixin blockers +
    #   Pillar 1 CFG-proven cold-branch deopt (`Insn::Tier3CallTrap`) 1:1 with Rust
    #   `VerifiedClassPool::verify_method_hybrid`.
    # - Channel 2 (`absent_tainted`): Pillar 2 unconditional `AbsentOptionalDepTrap` sites
    #   (methods with ZERO hard blockers whose absent-dep / Fabric intermediary refs block
    #   every clean path to `*return`), feeding JVMS §5.3.5 body-proven `absent_dep_classes`.
    # - Channel 3 (`client_tainted`): unconditional `ClientOnlyTrap` sites (methods with ZERO
    #   hard blockers whose client/datagen refs block every clean path to `*return`), feeding
    #   JVMS body-proven `client_classes` and §4.10.1.9 uninstantiable client class closure.
    hard_tainted: dict[tuple[str, str], list[str]] = {}
    absent_tainted: dict[tuple[str, str], list[str]] = {}
    client_tainted: dict[tuple[str, str], list[str]] = {}
    for node, reasons in direct_blockers.items():
        hard_reasons = [r for r in reasons if not r.startswith("client_only_unconditional:")]
        if hard_reasons:
            hard_tainted[node] = list(hard_reasons)
        else:
            client_tainted[node] = list(reasons)

    # Pillar 2 initial check: unconditional AbsentOptionalDepTrap enters `absent_tainted`
    for node, facts in method_facts.items():
        if node in hard_tainted or facts.is_entry_trapped or not facts.absent_dep_pcs:
            continue
        m = methods_by_class.get(node[0], {}).get(node[1])
        if m is None or m.code is None:
            continue
        if not _has_clean_path_to_return(
            m.code, facts.live_offsets, set(facts.absent_dep_pcs) | set(facts.client_only_pcs)
        ):
            first_owner = next(iter(facts.absent_dep_pcs.values()))
            absent_tainted[node] = [f"absent_optional_dep_unconditional:{first_owner}"]

    def _compute_node_bad_pcs(
        node: tuple[str, str],
        taint_set: dict[tuple[str, str], list[str]],
        include_lambda_captures: bool = True,
    ) -> tuple[set[int], str | None]:
        """Return `(bad_call_pcs, first_root_reason)` against `taint_set` for `node`."""
        facts = method_facts.get(node)
        if facts is None or facts.is_entry_trapped:
            return set(), None
        bad_call_pcs: set[int] = set()
        first_reason: str | None = None
        for call_pc, kind, payload in node_forward_sites.get(node, ()):
            if not include_lambda_captures and call_pc in facts.lambda_capture_pcs:
                continue
            if kind == "concrete":
                if payload in taint_set:
                    bad_call_pcs.add(call_pc)
                    if first_reason is None:
                        first_reason = taint_set[payload][0]
            elif kind == "poly":
                impls = iface_impl_map.get(payload, ())
                if impls and all(imp in taint_set for imp in impls):
                    bad_call_pcs.add(call_pc)
                    if first_reason is None:
                        first_reason = taint_set[impls[0]][0]
            elif kind == "svc_exact":
                for req_n in payload:
                    if req_n in taint_set:
                        bad_call_pcs.add(call_pc)
                        if first_reason is None:
                            first_reason = taint_set[req_n][0]
                        break
        return bad_call_pcs, first_reason

    def _run_cfg_worklist(
        target_taint: dict[tuple[str, str], list[str]],
        exclude_taint: set[tuple[str, str]],
        combined_lookup: dict[tuple[str, str], list[str]],
        include_cross_clinit: bool = False,
        include_lambda_captures: bool = True,
    ) -> None:
        q: deque[tuple[str, str]] = deque()
        in_q_local: set[tuple[str, str]] = set()

        def _enq(bad_node: tuple[str, str]) -> None:
            for caller in same_class_clinit_callers.get(bad_node, ()):
                if caller not in target_taint and caller not in exclude_taint and caller not in in_q_local:
                    in_q_local.add(caller)
                    q.append(caller)
            if include_cross_clinit:
                for caller in client_clinit_rev_deps.get(bad_node, ()):
                    if caller not in target_taint and caller not in exclude_taint and caller not in in_q_local:
                        in_q_local.add(caller)
                        q.append(caller)
            for caller in rev_call_sites.get(bad_node, ()):
                if caller not in target_taint and caller not in exclude_taint and caller not in in_q_local:
                    in_q_local.add(caller)
                    q.append(caller)
            if bad_node in impl_to_ifaces:
                for ikey in impl_to_ifaces[bad_node]:
                    impls = iface_impl_map.get(ikey, ())
                    if impls and all(imp in combined_lookup for imp in impls):
                        for caller in all_iface_callers.get(ikey, ()):
                            if caller not in target_taint and caller not in exclude_taint and caller not in in_q_local:
                                in_q_local.add(caller)
                                q.append(caller)

        for bad_node in list(target_taint.keys()):
            _enq(bad_node)

        while q:
            cand = q.popleft()
            in_q_local.discard(cand)
            if cand in target_taint or cand in exclude_taint:
                continue
            cname, sig = cand
            clinit_node = (cname, "<clinit>()V")
            if sig != "<clinit>()V" and clinit_node in target_taint:
                root_r = target_taint[clinit_node][0]
                prop = root_r if root_r.startswith("transitive_pool:") else f"transitive_pool:{root_r}"
                target_taint[cand] = [prop]
                combined_lookup[cand] = [prop]
                _enq(cand)
                continue
            if include_cross_clinit:
                facts = method_facts.get(cand)
                if facts is not None and not facts.is_entry_trapped:
                    unguarded_owners = {owner for owner, _ in facts.pool_calls}
                    clinit_hit = next(
                        (
                            (dep_cls, "<clinit>()V")
                            for dep_cls in facts.pool_clinit_deps
                            if (dep_cls, "<clinit>()V") in target_taint
                            and (
                                dep_cls in unguarded_owners
                                or not any(o == dep_cls for o, _ in facts.guarded_pool_calls)
                            )
                        ),
                        None,
                    )
                    if clinit_hit is not None:
                        root_r = target_taint[clinit_hit][0]
                        prop = root_r if root_r.startswith("transitive_pool:") else f"transitive_pool:{root_r}"
                        target_taint[cand] = [prop]
                        combined_lookup[cand] = [prop]
                        _enq(cand)
                        continue
            bad_call_pcs, first_reason = _compute_node_bad_pcs(
                cand, combined_lookup, include_lambda_captures=include_lambda_captures
            )
            facts = method_facts.get(cand)
            if facts is None or facts.is_entry_trapped:
                continue
            all_bad = bad_call_pcs | set(facts.absent_dep_pcs) | set(facts.client_only_pcs)
            if not bad_call_pcs:
                continue
            m = methods_by_class.get(cname, {}).get(sig)
            if m is None or m.code is None:
                continue
            if not _has_clean_path_to_return(m.code, facts.live_offsets, all_bad):
                root_r = first_reason or "transitive_pool:tier3_call"
                prop = root_r if root_r.startswith("transitive_pool:") else f"transitive_pool:{root_r}"
                target_taint[cand] = [prop]
                combined_lookup[cand] = [prop]
                _enq(cand)

    # Pass 4a–4e outer monotonic fixed-point loop:
    # Whenever Pass 4d/4e discovers new JVMS body-proven or closed-world `client_classes`,
    # `absent_dep_classes`, uninstantiable classes, or descriptor entry-trapped methods, we
    # mark their call sites in remaining live callers as `client_only_pcs` / `absent_dep_pcs`
    # and re-run the three-channel CFG worklists from the immutable `direct_blockers` seed so
    # cold-branch callers become trapped cleanly while unconditional callers remain fail-closed.
    _SECURITY_BLOCKER_PREFIXES = ("reflection", "io_net_process", "unsafe", "unliftable_mixin")
    _ENTRYPOINT_ANNOTATIONS = {
        "Lnet/neoforged/fml/common/Mod;",
        "Lnet/minecraftforge/fml/common/Mod;",
        "Lnet/neoforged/fml/common/EventBusSubscriber;",
        "Lnet/minecraftforge/fml/common/Mod$EventBusSubscriber;",
        "Lorg/spongepowered/asm/mixin/Mixin;",
    }
    _TRIVIAL_JDK_PARENTS = {
        "java/lang/Object",
        "java/lang/Record",
        "java/lang/Enum",
        "java/io/Serializable",
        "java/lang/Comparable",
        "java/lang/Cloneable",
        "java/lang/AutoCloseable",
    }

    referrers: dict[str, set[str]] = {}
    dynamically_named_classes: set[str] = set()
    for src_name, src_p in pool_by_name.items():
        for ref in src_p.referenced_classes:
            if ref != src_name and ref in pool_by_name:
                referrers.setdefault(ref, set()).add(src_name)
        for par in (src_p.super_class, *src_p.interfaces):
            if par and par != src_name and par in pool_by_name:
                referrers.setdefault(par, set()).add(src_name)
        for entry in src_p.cp:
            if entry is not None and entry[0] == CP_STRING:
                try:
                    lit = _cp_utf8(src_p.cp, entry[1]).replace(".", "/")
                except ClassParseError:
                    continue
                if lit in pool_by_name:
                    dynamically_named_classes.add(lit)

    def _is_non_synthetic_static(m: ParsedMethod) -> bool:
        return (
            (m.access_flags & 0x0008) != 0
            and (m.access_flags & 0x1000) == 0
            and m.name != "<clinit>"
            and not m.name.startswith(("lambda$", "access$"))
        )

    def _has_direct_security_blocker(cname: str, p: ParsedClass) -> bool:
        if any(a in UNLIFTABLE_MIXIN_ANNOTATIONS for a in p.annotations):
            return True
        for m in p.methods:
            if m.code is None:
                continue
            for b in direct_blockers.get((cname, f"{m.name}{m.descriptor}"), ()):
                if b.startswith(_SECURITY_BLOCKER_PREFIXES):
                    return True
        return False

    def _has_live_server_parent(cname: str) -> bool:
        return any(
            (par in policy.safe_owners or par in policy.surface_all_classes)
            and not _is_client_only_owner(par, client_classes)
            and not _is_absent_owner(par)
            and par not in _TRIVIAL_JDK_PARENTS
            for par in parents_of(cname)
        )

    base_hard_seed: dict[tuple[str, str], list[str]] = dict(hard_tainted)
    base_absent_seed: dict[tuple[str, str], list[str]] = dict(absent_tainted)
    base_client_seed: dict[tuple[str, str], list[str]] = dict(client_tainted)
    uninstantiable_client_classes: set[str] = set()
    uninstantiable_absent_classes: set[str] = set()
    client_entry_trapped: set[tuple[str, str]] = {
        node
        for node, f in method_facts.items()
        if f.is_entry_trapped and f.client_traps > 0 and f.absent_dep_traps == 0
    }
    absent_entry_trapped: set[tuple[str, str]] = {
        node
        for node, f in method_facts.items()
        if f.is_entry_trapped and f.absent_dep_traps > 0
    }

    for _outer_iter in range(8):
        # Reset three-channel taint maps from immutable direct seeds, excluding pruned classes
        # and descriptor-entry-trapped methods.
        pruned_classes = client_classes | datagen_classes | absent_dep_classes
        entry_trapped_all = client_entry_trapped | absent_entry_trapped

        hard_tainted = {
            n: list(r)
            for n, r in base_hard_seed.items()
            if n[0] not in pruned_classes and n not in entry_trapped_all
        }
        absent_tainted = {
            n: list(r)
            for n, r in base_absent_seed.items()
            if n[0] not in pruned_classes and n not in entry_trapped_all and n not in hard_tainted
        }
        client_tainted = {
            n: list(r)
            for n, r in base_client_seed.items()
            if n[0] not in pruned_classes and n not in entry_trapped_all and n not in hard_tainted and n not in absent_tainted
        }

        # Re-seed direct call-site traps against newly discovered client / absent-dep classes
        # and newly entry-trapped methods (cold branch -> trap; unconditional -> channel taint).
        if _outer_iter > 0:
            for node, facts in method_facts.items():
                cname, sig = node
                if cname in pruned_classes or node in entry_trapped_all or node in hard_tainted:
                    continue
                new_client_hit = False
                new_absent_hit = False
                for call_pc, kind, payload in node_forward_sites.get(node, ()):
                    if call_pc in facts.lambda_capture_pcs:
                        continue
                    if kind == "concrete":
                        t_cls = payload[0]
                        if t_cls in absent_dep_classes or payload in absent_entry_trapped:
                            if call_pc not in facts.absent_dep_pcs:
                                facts.absent_dep_pcs[call_pc] = t_cls
                                facts.absent_dep_traps += 1
                                new_absent_hit = True
                        elif t_cls in client_classes or t_cls in datagen_classes or payload in client_entry_trapped:
                            if call_pc not in facts.client_only_pcs:
                                facts.client_only_pcs[call_pc] = t_cls
                                facts.client_traps += 1
                                new_client_hit = True
                if (new_absent_hit or new_client_hit) and node not in absent_tainted and node not in client_tainted:
                    m = methods_by_class.get(cname, {}).get(sig)
                    if m is not None and m.code is not None:
                        all_trap_pcs = set(facts.absent_dep_pcs) | set(facts.client_only_pcs)
                        if not _has_clean_path_to_return(m.code, facts.live_offsets, all_trap_pcs):
                            if facts.absent_dep_pcs:
                                first_owner = next(iter(facts.absent_dep_pcs.values()))
                                absent_tainted[node] = [f"absent_optional_dep_unconditional:{first_owner}"]
                            elif facts.client_only_pcs:
                                first_owner = next(iter(facts.client_only_pcs.values()))
                                client_tainted[node] = [f"client_only_unconditional:{first_owner}"]

        # Pass 4a: Pillar 1 hard taint (strictly fail-closed when no clean server path avoids traps)
        _run_cfg_worklist(
            hard_tainted, set(), hard_tainted, include_cross_clinit=False, include_lambda_captures=True
        )

        # Pass 4b: Pillar 2 absent-optional-dep / cross-loader Fabric intermediary CFG worklist
        hard_keys = set(hard_tainted.keys())
        hard_plus_absent: dict[tuple[str, str], list[str]] = dict(hard_tainted)
        hard_plus_absent.update({k: v for k, v in absent_tainted.items() if k not in hard_tainted})
        absent_tainted = {k: v for k, v in absent_tainted.items() if k not in hard_tainted}
        _run_cfg_worklist(
            absent_tainted, hard_keys, hard_plus_absent, include_cross_clinit=True, include_lambda_captures=False
        )

        # Pass 4c: Pure client-only / datagen unconditional trap CFG worklist
        hard_absent_keys = hard_keys | set(absent_tainted.keys())
        all_taint_lookup: dict[tuple[str, str], list[str]] = dict(hard_plus_absent)
        client_tainted = {k: v for k, v in client_tainted.items() if k not in hard_absent_keys}
        all_taint_lookup.update(client_tainted)
        _run_cfg_worklist(
            client_tainted, hard_absent_keys, all_taint_lookup, include_cross_clinit=True, include_lambda_captures=False
        )

        # Pass 4d: JVMS body-proven class closure for BOTH `client_classes` and `absent_dep_classes`,
        # plus JVMS §4.10.1.9 uninstantiable client/absent-dep class closure.
        # Soundness invariants:
        # 1. Never prune an interface/abstract class that has live non-client abstract methods
        #    (e.g. `ProxyImpl` with 15 server abstract methods + 1 client default method).
        # 2. Never prune a class with a clean non-private `<init>` (e.g. `new GaugeGenerator()`)
        #    just because its only other method is descriptor-entry-trapped (`all_live_client` must
        #    respect constructible `<init>`!).
        outer_changed = False
        effective_client_types = client_classes | datagen_classes | uninstantiable_client_classes
        effective_absent_types = absent_dep_classes | uninstantiable_absent_classes
        for cname, p in pool_by_name.items():
            if cname in client_classes or cname in datagen_classes or cname in absent_dep_classes or cname in all_common_mixins:
                continue
            if (
                "Lorg/spongepowered/asm/mixin/Mixin;" in p.annotations
                or any(a in UNLIFTABLE_MIXIN_ANNOTATIONS for a in p.annotations)
            ):
                continue
            live_methods = [
                m
                for m in p.methods
                if m.code is not None
                and not (m.name == "<init>" and m.descriptor == "()V" and len(m.code) <= 5)
            ]
            if not live_methods:
                continue
            live_sigs = [f"{m.name}{m.descriptor}" for m in live_methods]
            if any((cname, sig) in hard_tainted for sig in live_sigs):
                continue
            ctors = [m for m in p.methods if m.name == "<init>" and m.code is not None]
            abstract_methods = [m for m in p.methods if m.code is None and (m.access_flags & 0x0400) != 0]

            def _is_client_node(
                nd: tuple[str, str],
                _ct: set[tuple[str, str]] = client_tainted,
                _cet: set[tuple[str, str]] = client_entry_trapped,
            ) -> bool:
                return nd in _ct or nd in _cet

            def _is_absent_node(
                nd: tuple[str, str],
                _at: set[tuple[str, str]] = absent_tainted,
                _aet: set[tuple[str, str]] = absent_entry_trapped,
            ) -> bool:
                return nd in _at or nd in _aet

            clinit_client = (cname, "<clinit>()V") in client_tainted
            has_live_server_abstract_for_client = any(
                not _descriptor_mentions_client_only(m.descriptor, effective_client_types)
                for m in abstract_methods
            )
            non_private_ctors = [m for m in ctors if (m.access_flags & 0x0002) == 0]
            all_ctors_are_client = (
                (p.access_flags & ACC_INTERFACE) == 0
                and bool(ctors)
                and (
                    all(_is_client_node((cname, f"{m.name}{m.descriptor}")) for m in non_private_ctors)
                    if non_private_ctors
                    else all(_is_client_node((cname, f"{m.name}{m.descriptor}")) for m in ctors)
                )
            )
            static_only_utility_client = (
                (p.access_flags & ACC_INTERFACE) == 0
                and not non_private_ctors
                and not has_live_server_abstract_for_client
                and any(_is_non_synthetic_static(m) for m in live_methods)
                and all(
                    _is_client_node((cname, f"{m.name}{m.descriptor}"))
                    for m in live_methods
                    if _is_non_synthetic_static(m)
                )
            )
            has_server_static_non_client = any(
                _is_non_synthetic_static(m)
                and not _is_client_node((cname, f"{m.name}{m.descriptor}"))
                for m in live_methods
            )
            if clinit_client or static_only_utility_client or (
                all_ctors_are_client
                and not has_server_static_non_client
                and not has_live_server_abstract_for_client
            ):
                client_classes.add(cname)
                outer_changed = True
                continue
            if all_ctors_are_client and cname not in uninstantiable_client_classes:
                uninstantiable_client_classes.add(cname)
                outer_changed = True

            clinit_absent = (cname, "<clinit>()V") in absent_tainted
            has_live_server_abstract_for_absent = any(
                not _descriptor_mentions_absent_optional_dep(
                    m.descriptor, pool_classes, policy, effective_absent_types, closed_world
                )
                and not _descriptor_mentions_client_only(m.descriptor, effective_client_types)
                for m in abstract_methods
            )
            ctor_check_list = non_private_ctors if non_private_ctors else ctors
            all_ctors_are_absent = (
                (p.access_flags & ACC_INTERFACE) == 0
                and bool(ctors)
                and all(
                    _is_absent_node((cname, f"{m.name}{m.descriptor}"))
                    or _is_client_node((cname, f"{m.name}{m.descriptor}"))
                    for m in ctor_check_list
                )
                and any(_is_absent_node((cname, f"{m.name}{m.descriptor}")) for m in ctor_check_list)
            )
            static_only_utility_absent = (
                (p.access_flags & ACC_INTERFACE) == 0
                and not non_private_ctors
                and not has_live_server_abstract_for_absent
                and any(_is_non_synthetic_static(m) for m in live_methods)
                and all(
                    _is_absent_node((cname, f"{m.name}{m.descriptor}"))
                    or _is_client_node((cname, f"{m.name}{m.descriptor}"))
                    for m in live_methods
                    if _is_non_synthetic_static(m)
                )
                and any(
                    _is_absent_node((cname, f"{m.name}{m.descriptor}"))
                    for m in live_methods
                    if _is_non_synthetic_static(m)
                )
            )
            has_server_static_non_absent = any(
                _is_non_synthetic_static(m)
                and not _is_absent_node((cname, f"{m.name}{m.descriptor}"))
                and not _is_client_node((cname, f"{m.name}{m.descriptor}"))
                for m in live_methods
            )
            if clinit_absent or static_only_utility_absent or (
                all_ctors_are_absent
                and not has_server_static_non_absent
                and not has_live_server_abstract_for_absent
            ):
                absent_dep_classes.add(cname)
                outer_changed = True
            elif all_ctors_are_absent and cname not in uninstantiable_absent_classes:
                uninstantiable_absent_classes.add(cname)
                outer_changed = True

        # Pass 4e: Closed-world JVMS exclusive reachability + inheritance + inner-class fixed point
        p3_changed = True
        while p3_changed:
            p3_changed = False
            for cname, p in pool_by_name.items():
                if (
                    cname in client_classes
                    or cname in datagen_classes
                    or cname in absent_dep_classes
                    or cname in all_common_mixins
                ):
                    continue
                if _has_direct_security_blocker(cname, p):
                    continue
                if any(_is_client_only_owner(par, client_classes) for par in parents_of(cname)):
                    client_classes.add(cname)
                    p3_changed = True
                    outer_changed = True
                    continue
                if any(par in absent_dep_classes for par in (p.super_class, *p.interfaces) if par):
                    absent_dep_classes.add(cname)
                    p3_changed = True
                    outer_changed = True
                    continue
                if "$" in cname:
                    outer = cname.rsplit("$", 1)[0]
                    if outer in client_classes and not _has_live_server_parent(cname):
                        client_classes.add(cname)
                        p3_changed = True
                        outer_changed = True
                        continue
                    if outer in absent_dep_classes and not _has_live_server_parent(cname):
                        absent_dep_classes.add(cname)
                        p3_changed = True
                        outer_changed = True
                        continue
                if closed_world:
                    if (
                        cname in dynamically_named_classes
                        or cname in all_service_provider_impls
                        or any(a in _ENTRYPOINT_ANNOTATIONS for a in p.annotations)
                        or _has_live_server_parent(cname)
                    ):
                        continue
                    refs = referrers.get(cname)
                    if refs:
                        if all(r in client_classes or r in datagen_classes for r in refs):
                            client_classes.add(cname)
                            p3_changed = True
                            outer_changed = True
                            continue
                        if all(
                            r in absent_dep_classes or r in client_classes or r in datagen_classes
                            for r in refs
                        ) and any(r in absent_dep_classes for r in refs):
                            absent_dep_classes.add(cname)
                            p3_changed = True
                            outer_changed = True
                            continue

        # JVMS §4.10.1.9 uninstantiable instance method & descriptor entry-trap cleanup
        effective_client_param_types = client_classes | uninstantiable_client_classes
        effective_absent_param_types = absent_dep_classes | uninstantiable_absent_classes

        for cname in uninstantiable_client_classes:
            p = pool_by_name.get(cname)
            if p is None:
                continue
            for m in p.methods:
                if (m.access_flags & 0x0008) == 0:
                    node = (cname, f"{m.name}{m.descriptor}")
                    if node in client_tainted:
                        client_tainted.pop(node, None)
                        if node not in client_entry_trapped:
                            client_entry_trapped.add(node)
                            outer_changed = True
                        facts = method_facts.get(node)
                        if facts is not None:
                            facts.client_traps = max(facts.client_traps, 1)
                            facts.is_entry_trapped = True

        for cname in uninstantiable_absent_classes:
            p = pool_by_name.get(cname)
            if p is None:
                continue
            for m in p.methods:
                if (m.access_flags & 0x0008) == 0:
                    node = (cname, f"{m.name}{m.descriptor}")
                    if node in absent_tainted:
                        absent_tainted.pop(node, None)
                        if node not in absent_entry_trapped:
                            absent_entry_trapped.add(node)
                            outer_changed = True
                        facts = method_facts.get(node)
                        if facts is not None:
                            facts.absent_dep_traps = max(facts.absent_dep_traps, 1)
                            facts.is_entry_trapped = True

        for taint_map in (hard_tainted, absent_tainted, client_tainted):
            for node in list(taint_map.keys()):
                cname, sig = node
                if cname in client_classes or cname in datagen_classes or cname in absent_dep_classes:
                    continue
                desc = "(" + sig.split("(", 1)[1] if "(" in sig else ""
                if _descriptor_mentions_client_only(desc, effective_client_param_types):
                    taint_map.pop(node, None)
                    if node not in client_entry_trapped:
                        client_entry_trapped.add(node)
                        outer_changed = True
                    facts = method_facts.get(node)
                    if facts is not None:
                        facts.client_traps = max(facts.client_traps, 1)
                        facts.is_entry_trapped = True
                    continue
                if _descriptor_mentions_absent_optional_dep(
                    desc, pool_classes, policy, effective_absent_param_types, closed_world
                ):
                    taint_map.pop(node, None)
                    if node not in absent_entry_trapped:
                        absent_entry_trapped.add(node)
                        outer_changed = True
                    facts = method_facts.get(node)
                    if facts is not None:
                        facts.absent_dep_traps = max(facts.absent_dep_traps, 1)
                        facts.is_entry_trapped = True

        if not outer_changed:
            break

    # Record final Pillar 1 & Pillar 2 trap counts on surviving Tier-2 methods
    cold_deopt_traps: dict[tuple[str, str], int] = {}
    absent_dep_traps: dict[tuple[str, str], int] = {}
    for node, facts in method_facts.items():
        if node in hard_tainted or node in absent_tainted or node in client_tainted:
            continue
        if facts.absent_dep_traps > 0:
            absent_dep_traps[node] = facts.absent_dep_traps
        bad_call_pcs, _ = _compute_node_bad_pcs(node, hard_tainted)
        if bad_call_pcs:
            cold_deopt_traps[node] = len(bad_call_pcs)

    # Whole-JAR client-only `@Mod` proof (zero data entries, zero common mixins, zero
    # ServiceLoader providers, >=1 `@Mod` entrypoint, and EVERY `@Mod` entrypoint is in
    # `client_classes`): dedicated server cannot construct or initialize any entrypoint.
    for b in bundles:
        if b.is_client_only_jar or b.data_entries > 0 or b.common_mixins or b.service_providers:
            continue
        mod_entries = [
            p
            for _, p in b.own_classes
            if "Lnet/neoforged/fml/common/Mod;" in p.annotations
            or "Lnet/minecraftforge/fml/common/Mod;" in p.annotations
        ]
        if mod_entries and all(p.this_class in client_classes for p in mod_entries):
            b.is_client_only_jar = True

    tainted_methods: dict[tuple[str, str], list[str]] = {}
    tainted_methods.update(client_tainted)
    tainted_methods.update(absent_tainted)
    tainted_methods.update(hard_tainted)

    return _ClosureAnalysis(
        client_classes=client_classes,
        datagen_classes=datagen_classes,
        method_facts=method_facts,
        tainted_methods=tainted_methods,
        absent_dep_classes=absent_dep_classes,
        cold_deopt_traps=cold_deopt_traps,
        absent_dep_traps=absent_dep_traps,
    )


def _score_jar_bundle(
    bundle: _ExtractedJarBundle,
    closure: _ClosureAnalysis,
    shim_surface: dict[str, dict[str, set[str]]] | None,
) -> dict[str, Any]:
    tier1_classes = 0
    tier1_absent_dep_classes = 0
    tier2_classes = 0
    tier2_arena_promoted = 0
    tier2_client_trapped_classes = 0
    tier2_client_trap_sites = 0
    tier2_cold_deopt_trapped_classes = 0
    tier2_cold_deopt_trap_sites = 0
    tier2_absent_dep_trapped_classes = 0
    tier2_absent_dep_trap_sites = 0
    tier3_classes = len(bundle.parse_errors)
    tier1_methods = 0
    tier2_methods = 0
    tier3_methods = 0
    blocker_counts: Counter[str] = Counter()
    if bundle.parse_errors:
        blocker_counts["malformed_class"] += len(bundle.parse_errors)
    tier3_jdk_refs: set[str] = set()
    tier3_class_details: list[dict[str, Any]] = []
    covered_mc_symbols: Counter[str] = Counter()
    missing_mc_symbols: Counter[str] = Counter()

    for entry_name, parsed in bundle.own_classes:
        cname = parsed.this_class
        if (
            bundle.is_client_only_jar
            or cname in closure.client_classes
            or cname in closure.datagen_classes
            or cname in closure.absent_dep_classes
            or _is_client_or_non_gameplay_class(parsed)
        ):
            tier1_classes += 1
            if cname in closure.absent_dep_classes:
                tier1_absent_dep_classes += 1
            tier1_methods += sum(1 for m in parsed.methods if m.code is not None)
            continue

        class_blockers: list[str] = []
        cls_has_unliftable = False
        for anno in parsed.annotations:
            if anno in UNLIFTABLE_MIXIN_ANNOTATIONS:
                class_blockers.append(f"unliftable_mixin:{UNLIFTABLE_MIXIN_ANNOTATIONS[anno]}")
                cls_has_unliftable = True

        class_used_arena = False
        class_client_traps = 0
        class_cold_deopt_traps = 0
        class_absent_dep_traps = 0
        has_live_code = False
        for method in parsed.methods:
            sig = f"{method.name}{method.descriptor}"
            node = (cname, sig)
            taint = closure.tainted_methods.get(node)
            if method.code is not None:
                if cls_has_unliftable or taint:
                    tier3_methods += 1
                else:
                    tier2_methods += 1
            if (
                method.name == "<init>"
                and method.descriptor == "()V"
                and method.code is not None
                and len(method.code) <= 5
            ):
                continue
            facts = closure.method_facts.get(node)
            if method.code is not None:
                has_live_code = True
            if facts is not None:
                if facts.used_arena:
                    class_used_arena = True
                class_client_traps += facts.client_traps
            if not taint:
                class_cold_deopt_traps += closure.cold_deopt_traps.get(node, 0)
                class_absent_dep_traps += closure.absent_dep_traps.get(node, 0)
            if taint:
                class_blockers.extend(taint)

        if not has_live_code and not class_blockers:
            tier1_classes += 1
            continue

        if not class_blockers:
            tier2_classes += 1
            if class_used_arena:
                tier2_arena_promoted += 1
            if class_client_traps > 0:
                tier2_client_trapped_classes += 1
                tier2_client_trap_sites += class_client_traps
            if class_cold_deopt_traps > 0:
                tier2_cold_deopt_trapped_classes += 1
                tier2_cold_deopt_trap_sites += class_cold_deopt_traps
            if class_absent_dep_traps > 0:
                tier2_absent_dep_trapped_classes += 1
                tier2_absent_dep_trap_sites += class_absent_dep_traps
            continue

        tier3_classes += 1
        seen: set[str] = set()
        unique_blockers = [b for b in class_blockers if not (b in seen or seen.add(b))]
        for b in unique_blockers:
            blocker_counts[b] += 1
        tier3_jdk_refs.update(parsed.referenced_classes)
        tier3_class_details.append({
            "class": cname,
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
    total_methods = tier1_methods + tier2_methods + tier3_methods
    method_avoid_pct = (
        100.0
        if total_methods == 0
        else round(((tier1_methods + tier2_methods) / total_methods) * 100.0, 2)
    )
    required_modules = compute_jlink_modules(tier3_jdk_refs) if tier3_classes > 0 else []
    if tier3_classes > 0:
        jar_tier = TIER3_MINIMAL_JVM
    elif tier2_classes > 0:
        jar_tier = TIER2_ZERO_JVM_WASM
    else:
        jar_tier = TIER1_DATA_DRIVEN

    return {
        "jar": str(bundle.jar_path),
        "tier": jar_tier,
        "needs_jre": bool(required_modules),
        "required_jvm_modules": required_modules,
        "loader_hints": {
            "neoforge_toml": bundle.has_neoforge_toml,
            "fabric_json": bundle.has_fabric_json,
            "client_only_jar": bundle.is_client_only_jar,
            "jarjar_embedded_jars": bundle.embedded_jar_count,
            "data_entries": bundle.data_entries,
            "asset_entries": bundle.asset_entries,
        },
        "total_classes": total_classes,
        TIER1_DATA_DRIVEN: tier1_classes,
        "tier1_absent_optional_dep_classes": tier1_absent_dep_classes,
        TIER2_ZERO_JVM_WASM: tier2_classes,
        "tier2_arena_value_objects_promoted": tier2_arena_promoted,
        "tier2_client_only_trapped_classes": tier2_client_trapped_classes,
        "tier2_client_only_trap_sites": tier2_client_trap_sites,
        "tier2_cold_deopt_trapped_classes": tier2_cold_deopt_trapped_classes,
        "tier2_cold_deopt_trap_sites": tier2_cold_deopt_trap_sites,
        "tier2_absent_dep_trapped_classes": tier2_absent_dep_trapped_classes,
        "tier2_absent_dep_trap_sites": tier2_absent_dep_trap_sites,
        TIER3_MINIMAL_JVM: tier3_classes,
        "jvm_avoidance_percent": avoid_pct,
        "total_methods": total_methods,
        "methods_by_tier": {
            TIER1_DATA_DRIVEN: tier1_methods,
            TIER2_ZERO_JVM_WASM: tier2_methods,
            TIER3_MINIMAL_JVM: tier3_methods,
        },
        "method_jvm_avoidance_percent": method_avoid_pct,
        "top_blockers": blocker_counts.most_common(20),
        "parse_errors": bundle.parse_errors,
        "tier3_classes": tier3_class_details[:50],
        "shim_surface_diff": {
            "covered_symbol_refs": sum(covered_mc_symbols.values()),
            "missing_symbol_refs": sum(missing_mc_symbols.values()),
            "missing_unique_symbols": len(missing_mc_symbols),
            "top_missing_symbols": missing_mc_symbols.most_common(30),
        },
    }


def classify_jar(
    jar_path: Path,
    shim_surface: dict[str, dict[str, set[str]]] | None = None,
    policy: Tier2Policy | None = None,
    closed_world_optional_deps: bool | None = None,
) -> dict[str, Any]:
    """Classify one mod JAR (including nested Jar-in-Jar closure) without launching a JVM."""
    policy = policy if policy is not None else default_tier2_policy()
    bundle, embedded_client = _extract_jar_bundle(jar_path)
    closure = _analyze_closure(
        [bundle],
        embedded_client,
        policy,
        closed_world_optional_deps=closed_world_optional_deps,
    )
    return _score_jar_bundle(bundle, closure, shim_surface)


def count_surface_backings(surface_path: Path) -> dict[str, int]:
    """Count classes per backing tier in one `shim-surface.json`."""
    raw = json.loads(surface_path.read_text(encoding="utf-8"))
    counts = {
        "backed_core": 0,
        "generated_pure": 0,
        "bytecode_verified_pure": 0,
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
    """Classify one or more JAR files or directories of JARs with companion-mod closure."""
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
            fabric_gen = ROOT / "compat" / "fabric-probe" / ".build" / "generated" / "shim-surface.json"
            if fabric_gen.is_file() and fabric_gen.resolve() != surface_path.resolve():
                extra_surfaces.insert(0, fabric_gen)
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

    bundles: list[_ExtractedJarBundle] = []
    all_embedded_client: set[str] = set()
    for jar in jars:
        bundle, emb_client = _extract_jar_bundle(jar)
        bundles.append(bundle)
        all_embedded_client.update(emb_client)

    closure = _analyze_closure(bundles, all_embedded_client, policy)
    reports = [_score_jar_bundle(bundle, closure, shim_surface) for bundle in bundles]
    total_classes = sum(r["total_classes"] for r in reports)
    classes_by_tier = {
        TIER1_DATA_DRIVEN: sum(r[TIER1_DATA_DRIVEN] for r in reports),
        TIER2_ZERO_JVM_WASM: sum(r[TIER2_ZERO_JVM_WASM] for r in reports),
        TIER3_MINIMAL_JVM: sum(r[TIER3_MINIMAL_JVM] for r in reports),
    }
    tier1_absent_dep = sum(r["tier1_absent_optional_dep_classes"] for r in reports)
    tier2_arena = sum(r["tier2_arena_value_objects_promoted"] for r in reports)
    tier2_client_trapped = sum(r["tier2_client_only_trapped_classes"] for r in reports)
    tier2_client_trap_sites = sum(r["tier2_client_only_trap_sites"] for r in reports)
    tier2_cold_deopt_trapped = sum(r["tier2_cold_deopt_trapped_classes"] for r in reports)
    tier2_cold_deopt_trap_sites = sum(r["tier2_cold_deopt_trap_sites"] for r in reports)
    tier2_absent_dep_trapped = sum(r["tier2_absent_dep_trapped_classes"] for r in reports)
    tier2_absent_dep_trap_sites = sum(r["tier2_absent_dep_trap_sites"] for r in reports)
    total_methods = sum(r["total_methods"] for r in reports)
    methods_by_tier = {
        TIER1_DATA_DRIVEN: sum(r["methods_by_tier"][TIER1_DATA_DRIVEN] for r in reports),
        TIER2_ZERO_JVM_WASM: sum(r["methods_by_tier"][TIER2_ZERO_JVM_WASM] for r in reports),
        TIER3_MINIMAL_JVM: sum(r["methods_by_tier"][TIER3_MINIMAL_JVM] for r in reports),
    }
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
    zero_jvm_methods = methods_by_tier[TIER1_DATA_DRIVEN] + methods_by_tier[TIER2_ZERO_JVM_WASM]
    method_avoid_pct = (
        100.0 if total_methods == 0 else round((zero_jvm_methods / total_methods) * 100.0, 2)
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
        "tier1_absent_optional_dep_classes": tier1_absent_dep,
        "tier2_arena_value_objects_promoted": tier2_arena,
        "tier2_client_only_trapped_classes": tier2_client_trapped,
        "tier2_client_only_trap_sites": tier2_client_trap_sites,
        "tier2_cold_deopt_trapped_classes": tier2_cold_deopt_trapped,
        "tier2_cold_deopt_trap_sites": tier2_cold_deopt_trap_sites,
        "tier2_absent_dep_trapped_classes": tier2_absent_dep_trapped,
        "tier2_absent_dep_trap_sites": tier2_absent_dep_trap_sites,
        "jvm_avoidance_percent": avoid_pct,
        "total_methods": total_methods,
        "methods_by_tier": methods_by_tier,
        "method_jvm_avoidance_percent": method_avoid_pct,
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
        source_text = _vm_source_text(vm_source)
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
    methods = report["methods_by_tier"]
    print(
        f"Classes: total={report['total_classes']} "
        f"{TIER1_DATA_DRIVEN}={classes[TIER1_DATA_DRIVEN]} "
        f"(absent_opt={report['tier1_absent_optional_dep_classes']}) "
        f"{TIER2_ZERO_JVM_WASM}={classes[TIER2_ZERO_JVM_WASM]} "
        f"(arena={report['tier2_arena_value_objects_promoted']}, "
        f"cold_deopt={report['tier2_cold_deopt_trapped_classes']}, "
        f"absent_dep_trap={report['tier2_absent_dep_trapped_classes']}) "
        f"{TIER3_MINIMAL_JVM}={classes[TIER3_MINIMAL_JVM]} "
        f"-> {report['jvm_avoidance_percent']}% avoid JVM"
    )
    print(
        f"Methods: total={report['total_methods']} "
        f"{TIER1_DATA_DRIVEN}={methods[TIER1_DATA_DRIVEN]} "
        f"{TIER2_ZERO_JVM_WASM}={methods[TIER2_ZERO_JVM_WASM]} "
        f"{TIER3_MINIMAL_JVM}={methods[TIER3_MINIMAL_JVM]} "
        f"-> {report['method_jvm_avoidance_percent']}% avoid JVM"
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
