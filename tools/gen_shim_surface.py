#!/usr/bin/env python3
"""Data-driven Vanilla 1.21.1 + NeoForge 21.1.172 + Fabric shim surface extractor.

Extracts exact JVM class hierarchy (`super`, `interfaces`), public/protected
methods, fields, enum constants, record components, and 4-tier fail-closed
backing status (`backed_core`, `generated_pure`, `generated_delegating`,
`signature_only_unbacked`) from local Vanilla/NeoForge JARs and mappings.

Clean-room / repository boundary:
- Generated Mojang-derived overlays MUST stay in gitignored build trees
  (default: `compat/neoforge-events/.build/generated/shim-surface.json` and
  `compat/fabric-probe/.build/generated/shim-surface.json`).
- `--mode core-enrich` updates only the clean-room checked-in core surfaces
  using hand-written `compat/neoforge-events/java/` and pinned NeoForge/Bus/FML
  dependency JARs (never Mojang-derived inputs).
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import re
import struct
import sys
import zipfile
from collections import deque
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Sequence, Set, Tuple

ROOT = Path(__file__).resolve().parents[1]
NEOFORGE_DIR = ROOT / "compat" / "neoforge-events"
FABRIC_DIR = ROOT / "compat" / "fabric-probe"
DEFAULT_NEOFORGE_CORE = NEOFORGE_DIR / "shim-surface.json"
DEFAULT_FABRIC_CORE = FABRIC_DIR / "shim-surface.json"
DEFAULT_FULL_OUT = NEOFORGE_DIR / ".build" / "generated" / "shim-surface.json"
DEFAULT_FABRIC_OUT = FABRIC_DIR / ".build" / "generated" / "shim-surface.json"

ACC_PUBLIC = 0x0001
ACC_PRIVATE = 0x0002
ACC_PROTECTED = 0x0004
ACC_STATIC = 0x0008
ACC_FINAL = 0x0010
ACC_NATIVE = 0x0100
ACC_INTERFACE = 0x0200
ACC_ABSTRACT = 0x0400
ACC_SYNTHETIC = 0x1000
ACC_ANNOTATION = 0x2000
ACC_ENUM = 0x4000

BACKING_RANK = {
    "signature_only_unbacked": 0,
    "bytecode_verified_pure": 1,
    "generated_pure": 2,
    "generated_delegating": 3,
    "backed_core": 4,
}

# Pure-Java runtime standard libraries shipped with Minecraft 1.21.1 itself
# (never client rendering/LWJGL/Netty transport/native libs).
RUNTIME_STDLIB_PREFIXES: Tuple[str, ...] = (
    "com/google/gson/",
    "com/google/common/",
    "it/unimi/dsi/fastutil/",
    "org/joml/",
    "org/apache/commons/lang3/",
    "org/apache/maven/artifact/versioning/",
    "com/electronwill/nightconfig/",
    "com/mojang/serialization/",
    "com/mojang/datafixers/",
    "com/mojang/brigadier/",
    "com/mojang/authlib/",
    "com/mojang/util/",
    "com/mojang/logging/",
    "com/mojang/math/",
    "kotlin/",
)

# Exact MC 1.21.1 Maven coordinates (group/artifact/preferred_version) for
# auto-detecting local Minecraft runtime stdlib JARs when not passed explicitly.
MC_1211_STDLIB_SPECS: Tuple[Tuple[str, str, str], ...] = (
    ("com/google/code/gson", "gson", "2.10.1"),
    ("com/google/guava", "guava", "32.1.2-jre"),
    ("it/unimi/dsi", "fastutil", "8.5.12"),
    ("org/joml", "joml", "1.10.5"),
    ("org/apache/commons", "commons-lang3", "3.14.0"),
    ("org/apache/maven", "maven-artifact", "3.8.5"),
    ("com/electronwill/night-config", "core", "3.8.3"),
    ("com/electronwill/night-config", "toml", "3.8.3"),
    ("com/mojang", "datafixerupper", "8.0.16"),
    ("com/mojang", "brigadier", "1.3.10"),
    ("com/mojang", "authlib", "6.0.54"),
    ("org/jetbrains/kotlin", "kotlin-stdlib", "2.0.20"),
)

# 199 non-deprecated JVM 21 opcodes matching Rust `TIER2_SUPPORTED_OPCODES`.
# Excludes deprecated jsr (0xA8), ret (0xA9), jsr_w (0xC9), and breakpoint (0xCA).
TIER2_199_OPCODES: Set[int] = (
    set(range(0x00, 0xA8))
    | set(range(0xAA, 0xC9))
)

# Hard-forbidden JDK/runtime namespaces & exact classes synchronized with Rust
# `is_forbidden_class` + `is_safe_granular_forbidden_owner`.
FORBIDDEN_JDK_PREFIXES: Tuple[str, ...] = (
    "java/lang/reflect/",
    "java/lang/invoke/",
    "java/lang/instrument/",
    "java/lang/management/",
    "java/lang/foreign/",
    "java/io/",
    "java/nio/file/",
    "java/nio/channels/",
    "java/net/",
    "javax/",
    "java/sql/",
    "java/security/",
    "java/rmi/",
    "java/awt/",
    "java/applet/",
    "java/beans/",
    "java/util/logging/",
    "java/util/prefs/",
    "java/util/jar/",
    "java/util/zip/",
    "sun/",
    "com/sun/",
    "jdk/",
    "io/netty/",
    "org/lwjgl/",
    "org/objectweb/asm/",
    "org/spongepowered/",
    "cpw/mods/",
)

FORBIDDEN_JDK_EXACT: Set[str] = {
    "java/lang/Runtime",
    "java/lang/Process",
    "java/lang/ProcessBuilder",
    "java/lang/ProcessHandle",
    "java/lang/ClassLoader",
    "java/lang/Thread",
    "java/lang/ThreadGroup",
    "java/lang/InheritableThreadLocal",
    "java/lang/SecurityManager",
    "java/lang/Compiler",
    "java/lang/Module",
    "java/lang/ModuleLayer",
    "java/lang/StackWalker",
    "java/lang/RuntimePermission",
    "java/util/ServiceLoader",
    "java/util/Timer",
    "java/util/TimerTask",
    "java/util/Scanner",
    "java/util/ResourceBundle",
}

# Pure in-memory `java/util/Properties` methods backed by HookArena Map
# (NEVER IO methods like `load`, `store`, `loadFromXML`, `storeToXML`, `save`, `list`).
SAFE_PROPERTIES_IN_MEMORY_METHODS: Set[str] = {
    "<init>",
    "put",
    "putIfAbsent",
    "putAll",
    "get",
    "getOrDefault",
    "getProperty",
    "setProperty",
    "remove",
    "containsKey",
    "containsValue",
    "size",
    "isEmpty",
    "clear",
    "keySet",
    "values",
    "entrySet",
    "stringPropertyNames",
    "forEach",
    "equals",
    "hashCode",
    "toString",
}

SAFE_PURE_IN_MEMORY_IO_CLASSES: Set[str] = {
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
}

SAFE_CONCURRENT_CLASSES: Set[str] = {
    "java/util/concurrent/ConcurrentHashMap",
    "java/util/concurrent/ConcurrentHashMap$KeySetView",
    "java/util/concurrent/ConcurrentMap",
    "java/util/concurrent/CopyOnWriteArrayList",
    "java/util/concurrent/CopyOnWriteArraySet",
    "java/util/concurrent/ConcurrentLinkedQueue",
    "java/util/concurrent/ConcurrentLinkedDeque",
    "java/util/concurrent/ConcurrentSkipListMap",
    "java/util/concurrent/ConcurrentSkipListSet",
    "java/util/concurrent/atomic/AtomicInteger",
    "java/util/concurrent/atomic/AtomicLong",
    "java/util/concurrent/atomic/AtomicBoolean",
    "java/util/concurrent/atomic/AtomicReference",
    "java/util/concurrent/atomic/AtomicIntegerArray",
    "java/util/concurrent/atomic/AtomicLongArray",
    "java/util/concurrent/atomic/AtomicReferenceArray",
    "java/util/concurrent/TimeUnit",
    "java/util/concurrent/CompletableFuture",
    "java/util/concurrent/Future",
    "java/util/concurrent/CompletionStage",
    "java/util/concurrent/locks/Lock",
    "java/util/concurrent/locks/ReentrantLock",
    "java/util/concurrent/locks/ReadWriteLock",
    "java/util/concurrent/locks/ReentrantReadWriteLock",
    "java/util/concurrent/locks/ReentrantReadWriteLock$ReadLock",
    "java/util/concurrent/locks/ReentrantReadWriteLock$WriteLock",
    "java/util/concurrent/ExecutionException",
    "java/util/concurrent/TimeoutException",
    "java/util/concurrent/CancellationException",
    "java/util/concurrent/CompletionException",
    "java/util/concurrent/RejectedExecutionException",
}

SAFE_COMPLETABLE_FUTURE_SYNC_METHODS: Set[str] = {
    "<init>",
    "completedFuture",
    "failedFuture",
    "allOf",
    "anyOf",
    "complete",
    "completeExceptionally",
    "isDone",
    "isCompletedExceptionally",
    "isCancelled",
    "join",
    "get",
    "getNow",
    "thenApply",
    "thenCompose",
    "thenAccept",
    "thenRun",
    "thenCombine",
    "exceptionally",
    "handle",
    "whenComplete",
    "equals",
    "hashCode",
    "toString",
}

SAFE_THREAD_READONLY_METHODS: Set[str] = {
    "currentThread",
    "getName",
    "getId",
    "threadId",
    "isAlive",
    "isInterrupted",
    "isDaemon",
    "getPriority",
    "getStackTrace",
    "equals",
    "hashCode",
    "toString",
}

SAFE_AWT_COLOR_METHODS: Set[str] = {
    "<init>",
    "getRGB",
    "getRed",
    "getGreen",
    "getBlue",
    "getAlpha",
    "brighter",
    "darker",
    "HSBtoRGB",
    "RGBtoHSB",
    "getHSBColor",
    "decode",
    "equals",
    "hashCode",
    "toString",
}

SAFE_AWT_COLOR_FIELDS: Set[str] = {
    "WHITE", "white", "BLACK", "black", "RED", "red", "GREEN", "green",
    "BLUE", "blue", "YELLOW", "yellow", "CYAN", "cyan", "MAGENTA", "magenta",
    "ORANGE", "orange", "PINK", "pink", "GRAY", "gray",
    "LIGHT_GRAY", "lightGray", "DARK_GRAY", "darkGray",
}

SAFE_SYSTEM_METHODS: Set[str] = {
    "arraycopy",
    "identityHashCode",
    "currentTimeMillis",
    "nanoTime",
    "lineSeparator",
    "getProperty",
}

SAFE_RUNTIME_READONLY_METHODS: Set[str] = {
    "getRuntime",
    "availableProcessors",
    "maxMemory",
    "totalMemory",
    "freeMemory",
    "equals",
    "hashCode",
    "toString",
}

# Pure immutable path-string algebra on `java/nio/file/Path` & `Paths`
# (ZERO disk IO: NEVER `Files.*`, `Path.toFile()`, `toRealPath()`, `register()`, `getFileSystem()`).
SAFE_PURE_PATH_METHODS: Set[str] = {
    "of",
    "get",
    "resolve",
    "resolveSibling",
    "getParent",
    "getFileName",
    "getRoot",
    "normalize",
    "toAbsolutePath",
    "relativize",
    "startsWith",
    "endsWith",
    "isAbsolute",
    "getNameCount",
    "getName",
    "subpath",
    "compareTo",
    "toString",
    "equals",
    "hashCode",
}

SAFE_CLASS_METHODS: Set[str] = {
    "getName",
    "getSimpleName",
    "getCanonicalName",
    "getTypeName",
    "getPackageName",
    "getPackage",
    "getClassLoader",
    "getResourceAsStream",
    "getModifiers",
    "isInstance",
    "cast",
    "isAssignableFrom",
    "isEnum",
    "isPrimitive",
    "isArray",
    "isInterface",
    "isRecord",
    "isAnonymousClass",
    "isLocalClass",
    "isMemberClass",
    "isSynthetic",
    "isAnnotation",
    "getDeclaringClass",
    "getEnclosingClass",
    "getEnumConstants",
    "getComponentType",
    "getSuperclass",
    "getInterfaces",
    "desiredAssertionStatus",
    "asSubclass",
    "isAnnotationPresent",
    "getAnnotation",
    "getDeclaredAnnotation",
    "toString",
    "equals",
    "hashCode",
    "getClass",
}

SAFE_PURE_URI_METHODS: Set[str] = {
    "<init>",
    "create",
    "parseServerAuthority",
    "normalize",
    "resolve",
    "relativize",
    "getScheme",
    "isAbsolute",
    "isOpaque",
    "getRawSchemeSpecificPart",
    "getSchemeSpecificPart",
    "getRawAuthority",
    "getAuthority",
    "getRawUserInfo",
    "getUserInfo",
    "getHost",
    "getPort",
    "getRawPath",
    "getPath",
    "getRawQuery",
    "getQuery",
    "getRawFragment",
    "getFragment",
    "toASCIIString",
    "compareTo",
    "equals",
    "hashCode",
    "toString",
}

SAFE_ASM_TYPE_METHODS: Set[str] = {
    "getType",
    "getObjectType",
    "getMethodType",
    "getReturnType",
    "getArgumentTypes",
    "getSort",
    "getDimensions",
    "getElementType",
    "getClassName",
    "getInternalName",
    "getDescriptor",
    "getSize",
    "equals",
    "hashCode",
    "toString",
}

SAFE_RESOURCE_BUNDLE_METHODS: Set[str] = {
    "getBundle",
    "getString",
    "getStringArray",
    "getObject",
    "containsKey",
    "keySet",
    "getKeys",
    "getBaseBundleName",
    "getLocale",
}

SAFE_CONNECTION_PURE_METHODS: Set[str] = {
    "isConnecting",
    "isConnected",
    "isMemoryConnection",
    "isEncrypted",
    "getReceiving",
    "getSending",
    "getPacketListener",
    "disconnect",
}

SAFE_REFLECT_ARRAY_METHODS: Set[str] = {
    "newInstance",
    "getLength",
}

SAFE_INVOKEDYNAMIC_BOOTSTRAPS: Set[Tuple[str, str]] = {
    ("java/lang/invoke/StringConcatFactory", "makeConcatWithConstants"),
    ("java/lang/invoke/StringConcatFactory", "makeConcat"),
    ("java/lang/invoke/LambdaMetafactory", "metafactory"),
    ("java/lang/invoke/LambdaMetafactory", "altMetafactory"),
    ("java/lang/runtime/ObjectMethods", "bootstrap"),
    ("java/lang/runtime/SwitchBootstraps", "typeSwitch"),
    ("java/lang/runtime/SwitchBootstraps", "enumSwitch"),
}

SAFE_PURE_JDK_PREFIXES: Tuple[str, ...] = (
    "java/lang/",
    "java/util/",
    "java/math/",
    "java/nio/charset/",
    "java/time/",
    "java/text/",
    "org/slf4j/",
    "org/apache/logging/log4j/",
    "com/mojang/logging/",
    "kotlin/",
)

# Pure static helper methods on `net/minecraft/Util` backed directly by deterministic
# Rust host intrinsics (never IO/ThreadPool/Process methods like `backgroundExecutor`,
# `ioPool`, `openFile`, `openUri`, or `getPlatform`).
SAFE_UTIL_PURE_METHODS: Set[str] = {
    "make",
    "makeDescriptionId",
    "copyAndAdd",
    "toMutableList",
    "getMillis",
    "getNanos",
    "getEpochMillis",
    "fixedSize",
    "createIndexLookup",
    "allOf",
    "anyOf",
    "pauseInIde",
    "logAndPauseIfInIde",
    "memoize",
    "getOrElse",
    "copyAndPut",
    "mapValues",
    "prefix",
    "shuffle",
    "shuffledCopy",
    "fetchChoiceType",
    "findNextInIterable",
    "findPreviousInIterable",
    "getRandom",
    "getRandomSafe",
    "isSymmetrical",
}

# Pure SAM functional interfaces and DFU combinators backed directly by
# deterministic Rust arena lambdas / intrinsics (`PureJdkOp` + `invoke_arena_lambda`).
# Treating these exact dispatch points as backed prevents closed-world CHA from
# letting one unrelated tainted implementor (e.g. `CacheBuilder$2 implements Supplier`
# using `sun.misc.Unsafe`, or DFU `Const$Instance`/`Monoid`) poison every pure caller.
SAFE_RUST_BACKED_METHODS: Set[Tuple[str, str]] = {
    ("com/google/common/base/Supplier", "get"),
    ("com/google/common/base/Function", "apply"),
    ("com/google/common/base/Predicate", "apply"),
    ("com/google/common/base/Predicate", "test"),
    ("com/mojang/serialization/codecs/RecordCodecBuilder", "create"),
    ("com/mojang/serialization/codecs/RecordCodecBuilder", "mapCodec"),
    ("com/mojang/serialization/codecs/RecordCodecBuilder", "point"),
    ("com/mojang/serialization/codecs/RecordCodecBuilder", "instance"),
    ("com/mojang/serialization/codecs/RecordCodecBuilder$Instance", "group"),
    ("com/mojang/serialization/codecs/RecordCodecBuilder$Instance", "point"),
    ("com/mojang/serialization/codecs/RecordCodecBuilder$Instance", "stable"),
    *((f"com/mojang/datafixers/Products$P{i}", "apply") for i in range(1, 17)),
    ("com/mojang/serialization/DataResult", "success"),
    ("com/mojang/serialization/DataResult", "error"),
    ("com/mojang/serialization/DataResult", "result"),
    ("com/mojang/serialization/DataResult", "isSuccess"),
    ("com/mojang/serialization/DataResult", "isError"),
    ("com/mojang/serialization/DataResult", "map"),
    ("com/mojang/serialization/DataResult", "flatMap"),
    ("com/mojang/serialization/DataResult", "getOrThrow"),
    ("com/mojang/serialization/Codec", "fieldOf"),
    ("com/mojang/serialization/Codec", "optionalFieldOf"),
    ("com/mojang/serialization/Codec", "lenientOptionalFieldOf"),
    ("com/mojang/serialization/Codec", "listOf"),
    ("com/mojang/serialization/Codec", "sizeLimitedListOf"),
    ("com/mojang/serialization/Codec", "xmap"),
    ("com/mojang/serialization/Codec", "comapFlatMap"),
    ("com/mojang/serialization/Codec", "flatXmap"),
    ("com/mojang/serialization/Codec", "flatComapMap"),
    ("com/mojang/serialization/Codec", "validate"),
    ("com/mojang/serialization/Codec", "unit"),
    ("com/mojang/serialization/Codec", "dispatch"),
    ("com/mojang/serialization/Codec", "either"),
    ("com/mojang/serialization/Codec", "xor"),
    ("com/mojang/serialization/Codec", "pair"),
    ("com/mojang/serialization/Codec", "unboundedMap"),
    ("com/mojang/serialization/Codec", "withAlternative"),
    ("com/mojang/serialization/Codec", "stringResolver"),
    ("com/mojang/serialization/codecs/PrimitiveCodec", "fieldOf"),
    ("com/mojang/serialization/codecs/PrimitiveCodec", "optionalFieldOf"),
    ("com/mojang/serialization/codecs/PrimitiveCodec", "lenientOptionalFieldOf"),
    ("com/mojang/serialization/codecs/PrimitiveCodec", "listOf"),
    ("com/mojang/serialization/codecs/PrimitiveCodec", "xmap"),
    ("com/mojang/serialization/codecs/PrimitiveCodec", "comapFlatMap"),
    ("com/mojang/serialization/codecs/PrimitiveCodec", "flatXmap"),
    ("com/mojang/serialization/codecs/PrimitiveCodec", "flatComapMap"),
    ("com/mojang/serialization/codecs/PrimitiveCodec", "validate"),
    ("com/mojang/serialization/MapCodec", "forGetter"),
    ("com/mojang/serialization/MapCodec", "codec"),
    ("com/mojang/serialization/MapCodec", "orElse"),
    ("com/mojang/serialization/MapCodec", "recursive"),
    ("com/mojang/serialization/MapCodec", "xmap"),
    ("com/mojang/serialization/MapCodec", "comapFlatMap"),
    ("com/mojang/serialization/MapCodec", "flatXmap"),
    ("com/mojang/serialization/MapCodec", "flatComapMap"),
    ("com/mojang/serialization/MapCodec", "validate"),
    ("com/mojang/serialization/MapCodec", "unit"),
    ("org/apache/commons/lang3/StringEscapeUtils", "escapeJava"),
    ("org/apache/commons/lang3/StringEscapeUtils", "unescapeJava"),
    ("org/joml/Matrix4f", "getRowColumn"),
    ("org/joml/Matrix4f", "setRowColumn"),
    ("org/joml/Matrix4f", "get"),
    ("org/joml/Matrix4f", "set"),
    ("com/google/common/cache/CacheBuilder", "newBuilder"),
    ("com/google/common/cache/CacheBuilder", "weakKeys"),
    ("com/google/common/cache/CacheBuilder", "weakValues"),
    ("com/google/common/cache/CacheBuilder", "softValues"),
    ("com/google/common/cache/CacheBuilder", "recordStats"),
    ("com/google/common/cache/CacheBuilder", "initialCapacity"),
    ("com/google/common/cache/CacheBuilder", "concurrencyLevel"),
    ("com/google/common/cache/CacheBuilder", "maximumSize"),
    ("com/google/common/cache/CacheBuilder", "maximumWeight"),
    ("com/google/common/cache/CacheBuilder", "expireAfterWrite"),
    ("com/google/common/cache/CacheBuilder", "expireAfterAccess"),
    ("com/google/common/cache/CacheBuilder", "refreshAfterWrite"),
    ("com/google/common/cache/CacheBuilder", "build"),
    ("com/google/common/cache/CacheLoader", "from"),
    ("com/google/common/cache/Cache", "getIfPresent"),
    ("com/google/common/cache/Cache", "get"),
    ("com/google/common/cache/Cache", "put"),
    ("com/google/common/cache/Cache", "putAll"),
    ("com/google/common/cache/Cache", "invalidate"),
    ("com/google/common/cache/Cache", "invalidateAll"),
    ("com/google/common/cache/Cache", "size"),
    ("com/google/common/cache/Cache", "asMap"),
    ("com/google/common/cache/Cache", "cleanUp"),
    ("com/google/common/cache/LoadingCache", "getIfPresent"),
    ("com/google/common/cache/LoadingCache", "get"),
    ("com/google/common/cache/LoadingCache", "getUnchecked"),
    ("com/google/common/cache/LoadingCache", "apply"),
    ("com/google/common/cache/LoadingCache", "put"),
    ("com/google/common/cache/LoadingCache", "putAll"),
    ("com/google/common/cache/LoadingCache", "invalidate"),
    ("com/google/common/cache/LoadingCache", "invalidateAll"),
    ("com/google/common/cache/LoadingCache", "size"),
    ("com/google/common/cache/LoadingCache", "asMap"),
    ("com/google/common/cache/LoadingCache", "cleanUp"),
    # Pure in-memory Gson / GsonBuilder intrinsics
    ("com/google/gson/GsonBuilder", "<init>"),
    ("com/google/gson/GsonBuilder", "setPrettyPrinting"),
    ("com/google/gson/GsonBuilder", "disableHtmlEscaping"),
    ("com/google/gson/GsonBuilder", "serializeNulls"),
    ("com/google/gson/GsonBuilder", "enableComplexMapKeySerialization"),
    ("com/google/gson/GsonBuilder", "disableInnerClassSerialization"),
    ("com/google/gson/GsonBuilder", "generateNonExecutableJson"),
    ("com/google/gson/GsonBuilder", "excludeFieldsWithoutExposeAnnotation"),
    ("com/google/gson/GsonBuilder", "setLenient"),
    ("com/google/gson/GsonBuilder", "serializeSpecialFloatingPointValues"),
    ("com/google/gson/GsonBuilder", "setFieldNamingPolicy"),
    ("com/google/gson/GsonBuilder", "setFieldNamingStrategy"),
    ("com/google/gson/GsonBuilder", "setLongSerializationPolicy"),
    ("com/google/gson/GsonBuilder", "setDateFormat"),
    ("com/google/gson/GsonBuilder", "setObjectToNumberStrategy"),
    ("com/google/gson/GsonBuilder", "setNumberToNumberStrategy"),
    ("com/google/gson/GsonBuilder", "setStrictness"),
    ("com/google/gson/GsonBuilder", "setFormattingStyle"),
    ("com/google/gson/GsonBuilder", "registerTypeAdapter"),
    ("com/google/gson/GsonBuilder", "registerTypeHierarchyAdapter"),
    ("com/google/gson/GsonBuilder", "registerTypeAdapterFactory"),
    ("com/google/gson/GsonBuilder", "addSerializationExclusionStrategy"),
    ("com/google/gson/GsonBuilder", "addDeserializationExclusionStrategy"),
    ("com/google/gson/GsonBuilder", "setExclusionStrategies"),
    ("com/google/gson/GsonBuilder", "excludeFieldsWithModifiers"),
    ("com/google/gson/GsonBuilder", "setVersion"),
    ("com/google/gson/GsonBuilder", "create"),
    ("com/google/gson/Gson", "<init>"),
    ("com/google/gson/Gson", "newBuilder"),
    ("com/google/gson/Gson", "toJson"),
    ("com/google/gson/Gson", "toJsonTree"),
    ("com/google/gson/Gson", "fromJson"),
    # Guava BiMap intrinsics
    ("com/google/common/collect/HashBiMap", "create"),
    ("com/google/common/collect/HashBiMap", "inverse"),
    ("com/google/common/collect/HashBiMap", "forcePut"),
    ("com/google/common/collect/HashBiMap", "values"),
    ("com/google/common/collect/BiMap", "inverse"),
    ("com/google/common/collect/BiMap", "forcePut"),
    ("com/google/common/collect/BiMap", "values"),
    ("com/google/common/collect/ImmutableBiMap", "of"),
    ("com/google/common/collect/ImmutableBiMap", "copyOf"),
    ("com/google/common/collect/ImmutableBiMap", "inverse"),
    ("com/google/common/collect/ImmutableBiMap", "values"),
    # Pure Gson JsonParser & Commons Validate & oshi Tuple & ServiceLoader intrinsics
    ("com/google/gson/JsonParser", "parseString"),
    ("com/google/gson/JsonParser", "parseReader"),
    ("com/google/gson/JsonParser", "parse"),
    ("org/apache/commons/lang3/Validate", "notNull"),
    ("org/apache/commons/lang3/Validate", "isTrue"),
    ("org/apache/commons/lang3/Validate", "notEmpty"),
    ("org/apache/commons/lang3/Validate", "notBlank"),
    ("org/apache/commons/lang3/Validate", "validState"),
    ("org/apache/commons/lang3/Validate", "inclusiveBetween"),
    ("org/apache/commons/lang3/Validate", "exclusiveBetween"),
    ("org/apache/commons/lang3/Validate", "finite"),
    ("org/apache/commons/lang3/Validate", "notNaN"),
    ("org/apache/commons/lang3/Validate", "noNullElements"),
    ("org/apache/commons/lang3/Validate", "validIndex"),
    ("oshi/util/tuples/Pair", "<init>"),
    ("oshi/util/tuples/Pair", "getA"),
    ("oshi/util/tuples/Pair", "getB"),
    ("oshi/util/tuples/Triplet", "<init>"),
    ("oshi/util/tuples/Triplet", "getA"),
    ("oshi/util/tuples/Triplet", "getB"),
    ("oshi/util/tuples/Triplet", "getC"),
    ("java/util/ServiceLoader", "load"),
    ("java/util/ServiceLoader", "findFirst"),
    ("java/util/ServiceLoader", "iterator"),
    ("java/util/ServiceLoader", "stream"),
    # Wave 3: pure ArrayUtils + Util.fetchChoiceType + MapCodec.recursive + StreamSupport
    ("org/apache/commons/lang3/ArrayUtils", "add"),
    ("org/apache/commons/lang3/ArrayUtils", "addAll"),
    ("org/apache/commons/lang3/ArrayUtils", "indexOf"),
    ("org/apache/commons/lang3/ArrayUtils", "contains"),
    ("org/apache/commons/lang3/ArrayUtils", "remove"),
    ("org/apache/commons/lang3/ArrayUtils", "removeElement"),
    ("org/apache/commons/lang3/ArrayUtils", "subarray"),
    ("org/apache/commons/lang3/ArrayUtils", "reverse"),
    ("org/apache/commons/lang3/ArrayUtils", "toObject"),
    ("org/apache/commons/lang3/ArrayUtils", "toPrimitive"),
    ("org/apache/commons/lang3/ArrayUtils", "clone"),
    ("org/apache/commons/lang3/ArrayUtils", "isEmpty"),
    ("org/apache/commons/lang3/ArrayUtils", "isNotEmpty"),
    ("net/minecraft/Util", "fetchChoiceType"),
    ("com/mojang/serialization/MapCodec", "recursive"),
    # Wave 4: pure Path algebra, deterministic System.getProperty/Runtime, BreakIterator,
    # joptsimple Strings, Util shuffle/random/iterable, ThreadLocal, Oshi Quartet/Quintet,
    # Class/ClassLoader closed-JAR resources, Package.getName, DateTimeFormatter.
    ("oshi/util/tuples/Quartet", "<init>"),
    ("oshi/util/tuples/Quartet", "getA"),
    ("oshi/util/tuples/Quartet", "getB"),
    ("oshi/util/tuples/Quartet", "getC"),
    ("oshi/util/tuples/Quartet", "getD"),
    ("oshi/util/tuples/Quintet", "<init>"),
    ("oshi/util/tuples/Quintet", "getA"),
    ("oshi/util/tuples/Quintet", "getB"),
    ("oshi/util/tuples/Quintet", "getC"),
    ("oshi/util/tuples/Quintet", "getD"),
    ("oshi/util/tuples/Quintet", "getE"),
    ("joptsimple/internal/Strings", "repeat"),
    ("joptsimple/internal/Strings", "isNullOrEmpty"),
    ("joptsimple/internal/Strings", "join"),
    ("java/nio/file/Path", "of"),
    ("java/nio/file/Paths", "get"),
    ("java/nio/file/Path", "resolve"),
    ("java/nio/file/Path", "resolveSibling"),
    ("java/nio/file/Path", "getParent"),
    ("java/nio/file/Path", "getFileName"),
    ("java/nio/file/Path", "getRoot"),
    ("java/nio/file/Path", "normalize"),
    ("java/nio/file/Path", "toAbsolutePath"),
    ("java/nio/file/Path", "relativize"),
    ("java/nio/file/Path", "startsWith"),
    ("java/nio/file/Path", "endsWith"),
    ("java/nio/file/Path", "isAbsolute"),
    ("java/nio/file/Path", "getNameCount"),
    ("java/nio/file/Path", "getName"),
    ("java/nio/file/Path", "subpath"),
    ("java/nio/file/Path", "compareTo"),
    ("java/nio/file/Path", "toString"),
    ("java/lang/System", "getProperty"),
    ("java/lang/Runtime", "getRuntime"),
    ("java/lang/Runtime", "availableProcessors"),
    ("java/lang/Runtime", "maxMemory"),
    ("java/lang/Runtime", "totalMemory"),
    ("java/lang/Runtime", "freeMemory"),
    ("java/lang/Class", "getPackage"),
    ("java/lang/Package", "getName"),
    ("java/lang/Class", "getResourceAsStream"),
    ("java/lang/ClassLoader", "getResourceAsStream"),
    ("java/text/BreakIterator", "getLineInstance"),
    ("java/text/BreakIterator", "getWordInstance"),
    ("java/text/BreakIterator", "getCharacterInstance"),
    ("java/text/BreakIterator", "getSentenceInstance"),
    ("java/text/BreakIterator", "setText"),
    ("java/text/BreakIterator", "first"),
    ("java/text/BreakIterator", "last"),
    ("java/text/BreakIterator", "next"),
    ("java/text/BreakIterator", "previous"),
    ("java/text/BreakIterator", "current"),
    ("java/text/BreakIterator", "following"),
    ("java/text/BreakIterator", "preceding"),
    ("java/text/BreakIterator", "isBoundary"),
    ("java/lang/ThreadLocal", "<init>"),
    ("java/lang/ThreadLocal", "withInitial"),
    ("java/lang/ThreadLocal", "get"),
    ("java/lang/ThreadLocal", "set"),
    ("java/lang/ThreadLocal", "remove"),
    ("java/time/format/DateTimeFormatter", "ofPattern"),
    ("java/time/format/DateTimeFormatter", "format"),
    # Wave 5: ServiceLoader$Provider, AtomicDouble, Connection safe queries, Kotlin Function0..22
    ("java/util/ServiceLoader$Provider", "type"),
    ("java/util/ServiceLoader$Provider", "get"),
    ("com/google/common/util/concurrent/AtomicDouble", "<init>"),
    ("com/google/common/util/concurrent/AtomicDouble", "get"),
    ("com/google/common/util/concurrent/AtomicDouble", "set"),
    ("com/google/common/util/concurrent/AtomicDouble", "lazySet"),
    ("com/google/common/util/concurrent/AtomicDouble", "getAndSet"),
    ("com/google/common/util/concurrent/AtomicDouble", "compareAndSet"),
    ("com/google/common/util/concurrent/AtomicDouble", "weakCompareAndSet"),
    ("com/google/common/util/concurrent/AtomicDouble", "getAndAdd"),
    ("com/google/common/util/concurrent/AtomicDouble", "addAndGet"),
    ("com/google/common/util/concurrent/AtomicDouble", "intValue"),
    ("com/google/common/util/concurrent/AtomicDouble", "longValue"),
    ("com/google/common/util/concurrent/AtomicDouble", "floatValue"),
    ("com/google/common/util/concurrent/AtomicDouble", "doubleValue"),
    ("net/minecraft/network/Connection", "isConnecting"),
    ("net/minecraft/network/Connection", "isConnected"),
    ("net/minecraft/network/Connection", "isMemoryConnection"),
    ("net/minecraft/network/Connection", "isEncrypted"),
    ("net/minecraft/network/Connection", "getReceiving"),
    ("net/minecraft/network/Connection", "getSending"),
    ("net/minecraft/network/Connection", "getPacketListener"),
    ("net/minecraft/network/Connection", "disconnect"),
    *((f"kotlin/jvm/functions/Function{i}", "invoke") for i in range(0, 23)),
}

# Pure IEEE-754 deterministic `org/joml/Math` intrinsics backed directly by Rust
# (never `random()` or `org/joml/Options` host system property reads).
SAFE_JOML_MATH_METHODS: Set[str] = {
    "abs", "min", "max", "clamp", "sin", "cos", "cosFromSin", "tan",
    "asin", "acos", "safeAsin", "safeAcos", "atan2", "fastAtan2",
    "sqrt", "invsqrt", "fma", "lerp", "floor", "ceil", "round",
    "roundHalfDown", "roundHalfEven", "roundHalfUp", "roundUsing",
    "toRadians", "toDegrees", "exp", "signum", "isFinite", "absEqualsOne",
}


def _is_rust_backed_stdlib_method(owner: str, mname: str) -> bool:
    if (owner, mname) in SAFE_RUST_BACKED_METHODS:
        return True
    if owner == "org/joml/Math" and mname in SAFE_JOML_MATH_METHODS:
        return True
    if mname == "apply" and owner.startswith("com/mojang/datafixers/Products$P"):
        suffix = owner[len("com/mojang/datafixers/Products$P") :]
        if suffix.isdigit() and 1 <= int(suffix) <= 16:
            return True
    if mname == "apply" and owner.startswith("com/mojang/datafixers/util/Function"):
        suffix = owner[len("com/mojang/datafixers/util/Function") :]
        if suffix.isdigit() and 3 <= int(suffix) <= 16:
            return True
    return False

SAFE_PURE_NIO_EXACT: Set[str] = {
    "java/nio/ByteBuffer",
    "java/nio/Buffer",
    "java/nio/ByteOrder",
    "java/nio/CharBuffer",
    "java/nio/IntBuffer",
    "java/nio/LongBuffer",
    "java/nio/FloatBuffer",
    "java/nio/DoubleBuffer",
    "java/nio/ShortBuffer",
    "java/nio/BufferOverflowException",
    "java/nio/BufferUnderflowException",
    "java/nio/ReadOnlyBufferException",
    "java/nio/InvalidMarkException",
}

SAFE_NETTY_BUF_CLASSES: Set[str] = {
    "io/netty/buffer/ByteBuf",
    "io/netty/buffer/Unpooled",
    "io/netty/buffer/ByteBufAllocator",
    "io/netty/buffer/ByteBufInputStream",
    "io/netty/buffer/ByteBufOutputStream",
    "io/netty/buffer/ByteBufUtil",
    "io/netty/handler/codec/CodecException",
    "io/netty/handler/codec/DecoderException",
    "io/netty/handler/codec/EncoderException",
    "io/netty/util/AttributeKey",
    "io/netty/util/ResourceLeakDetector",
    "io/netty/util/ResourceLeakDetector$Level",
}

SAFE_JUL_CLASSES: Set[str] = {
    "java/util/logging/Logger",
    "java/util/logging/Level",
}

SAFE_JUL_LOGGER_METHODS: Set[str] = {
    "getLogger",
    "getAnonymousLogger",
    "log",
    "logp",
    "severe",
    "warning",
    "info",
    "config",
    "fine",
    "finer",
    "finest",
    "entering",
    "exiting",
    "throwing",
    "isLoggable",
    "getName",
    "getLevel",
}

# Declarative pure immutable value / geometry / NBT / chat / registry-key classes
# that require no mutable world state and can be deterministically generated or
# served purely in-memory.
GENERATED_PURE_CLASSES: Set[str] = {
    # Geometry / positions / hit results
    "net/minecraft/core/Vec3i",
    "net/minecraft/world/phys/Vec3",
    "net/minecraft/world/phys/Vec2",
    "net/minecraft/world/phys/AABB",
    "net/minecraft/world/level/ChunkPos",
    "net/minecraft/core/SectionPos",
    "net/minecraft/core/GlobalPos",
    "net/minecraft/core/BlockPos$MutableBlockPos",
    "net/minecraft/world/phys/HitResult",
    "net/minecraft/world/phys/HitResult$Type",
    "net/minecraft/world/phys/BlockHitResult",
    "net/minecraft/world/phys/EntityHitResult",
    "net/minecraft/util/Mth",
    "net/minecraft/util/Tuple",
    "net/minecraft/util/Unit",
    "net/minecraft/util/TriState",
    # NBT Tag hierarchy (pure value trees)
    "net/minecraft/nbt/Tag",
    "net/minecraft/nbt/TagTypes",
    "net/minecraft/nbt/TagType",
    "net/minecraft/nbt/EndTag",
    "net/minecraft/nbt/NumericTag",
    "net/minecraft/nbt/ByteTag",
    "net/minecraft/nbt/ShortTag",
    "net/minecraft/nbt/IntTag",
    "net/minecraft/nbt/LongTag",
    "net/minecraft/nbt/FloatTag",
    "net/minecraft/nbt/DoubleTag",
    "net/minecraft/nbt/StringTag",
    "net/minecraft/nbt/CollectionTag",
    "net/minecraft/nbt/ByteArrayTag",
    "net/minecraft/nbt/IntArrayTag",
    "net/minecraft/nbt/LongArrayTag",
    "net/minecraft/nbt/CompoundTag",
    "net/minecraft/nbt/ListTag",
    # Chat / text components
    "net/minecraft/network/chat/Component",
    "net/minecraft/network/chat/MutableComponent",
    "net/minecraft/network/chat/FormattedText",
    "net/minecraft/network/chat/Style",
    "net/minecraft/network/chat/TextColor",
    "net/minecraft/network/chat/ClickEvent",
    "net/minecraft/network/chat/HoverEvent",
    "net/minecraft/network/chat/CommonComponents",
    # Registry keys / tags / identifiers / constant holders
    "net/minecraft/resources/ResourceLocation",
    "net/minecraft/resources/ResourceKey",
    "net/minecraft/core/registries/Registries",
    "net/minecraft/tags/TagKey",
    "net/minecraft/tags/BlockTags",
    "net/minecraft/tags/ItemTags",
    "net/minecraft/tags/EntityTypeTags",
    "net/minecraft/tags/BiomeTags",
    "net/minecraft/tags/FluidTags",
    "net/minecraft/tags/DamageTypeTags",
    "net/minecraft/tags/EnchantmentTags",
    "net/minecraft/tags/GameEventTags",
    "net/minecraft/tags/StructureTags",
    "net/minecraft/tags/BannerPatternTags",
    "net/minecraft/tags/CatVariantTags",
    "net/minecraft/tags/PaintingVariantTags",
    "net/minecraft/tags/PoiTypeTags",
    "net/minecraft/tags/InstrumentTags",
    "net/minecraft/tags/FlatLevelGeneratorPresetTags",
    "net/minecraft/tags/WorldPresetTags",
    "net/minecraft/sounds/SoundEvent",
    "net/minecraft/sounds/SoundEvents",
    "net/minecraft/world/damagesource/DamageTypes",
    "net/minecraft/world/damagesource/DamageType",
    "net/minecraft/world/effect/MobEffects",
    "net/minecraft/world/effect/MobEffect",
    "net/minecraft/world/effect/MobEffectInstance",
    "net/minecraft/world/item/enchantment/Enchantments",
    "net/minecraft/world/item/enchantment/Enchantment",
    "net/minecraft/world/level/dimension/DimensionType",
    "net/minecraft/world/level/dimension/BuiltinDimensionTypes",
    "net/minecraft/world/level/biome/Biomes",
    "net/minecraft/core/component/DataComponents",
    "net/minecraft/core/component/DataComponentType",
    "net/minecraft/core/component/DataComponentMap",
    "net/minecraft/core/component/DataComponentPatch",
    "net/minecraft/world/InteractionResultHolder",
    "net/minecraft/world/ItemInteractionResult",
    "net/minecraft/util/RandomSource",
    "net/minecraft/util/valueproviders/IntProvider",
    "net/minecraft/util/valueproviders/ConstantInt",
    "net/minecraft/util/valueproviders/UniformInt",
    # NeoForge pure tags / common constants / utilities
    "net/neoforged/neoforge/common/Tags",
    "net/neoforged/neoforge/common/Tags$Blocks",
    "net/neoforged/neoforge/common/Tags$Items",
    "net/neoforged/neoforge/common/Tags$EntityTypes",
    "net/neoforged/neoforge/common/Tags$Fluids",
    "net/neoforged/neoforge/common/Tags$Biomes",
    "net/neoforged/neoforge/common/Tags$DamageTypes",
    "net/neoforged/neoforge/common/Tags$Enchantments",
    "net/neoforged/neoforge/common/ItemAbilities",
    "net/neoforged/neoforge/common/ItemAbility",
    "net/neoforged/neoforge/common/util/TriState",
    "net/neoforged/neoforge/fluids/FluidStack",
    # Pure geometry / shapes / bounding / collections / sound / food / attributes / data holders
    "net/minecraft/world/level/levelgen/structure/BoundingBox",
    "net/minecraft/world/phys/shapes/VoxelShape",
    "net/minecraft/world/phys/shapes/Shapes",
    "net/minecraft/world/phys/shapes/BooleanOp",
    "net/minecraft/world/phys/shapes/CollisionContext",
    "net/minecraft/core/NonNullList",
    "net/minecraft/world/level/block/SoundType",
    "net/minecraft/world/item/component/CustomData",
    "net/minecraft/world/food/FoodProperties",
    "net/minecraft/world/food/FoodProperties$Builder",
    "net/minecraft/world/food/Foods",
    "net/minecraft/world/item/Rarity",
    "net/minecraft/world/item/Tiers",
    "net/minecraft/world/item/Tier",
    "net/minecraft/world/item/ArmorMaterials",
    "net/minecraft/world/item/ArmorMaterial",
    "net/minecraft/world/item/CreativeModeTabs",
    "net/minecraft/world/item/CreativeModeTab",
    "net/minecraft/world/item/CreativeModeTab$Output",
    "net/minecraft/world/item/CreativeModeTab$Builder",
    "net/minecraft/world/entity/ai/attributes/Attributes",
    "net/minecraft/world/entity/ai/attributes/Attribute",
    "net/minecraft/world/entity/ai/attributes/AttributeModifier",
    "net/minecraft/world/entity/ai/attributes/AttributeSupplier",
    "net/minecraft/world/entity/ai/attributes/AttributeSupplier$Builder",
    "net/minecraft/world/entity/ai/attributes/AttributeInstance",
    "net/minecraft/world/entity/ai/attributes/AttributeMap",
    "net/minecraft/world/entity/player/Abilities",
    "net/minecraft/world/damagesource/DamageSource",
    "net/minecraft/world/damagesource/DamageSources",
    "net/minecraft/core/particles/ParticleTypes",
    "net/minecraft/core/particles/ParticleOptions",
    "net/minecraft/core/particles/SimpleParticleType",
    "net/minecraft/core/RegistryAccess",
    "net/minecraft/core/RegistryAccess$Frozen",
    "net/minecraft/network/syncher/SynchedEntityData",
    "net/minecraft/network/syncher/SynchedEntityData$Builder",
    "net/minecraft/network/syncher/EntityDataAccessor",
    "net/minecraft/network/syncher/EntityDataSerializer",
    "net/minecraft/network/syncher/EntityDataSerializers",
    "net/neoforged/neoforge/common/ModConfigSpec",
    "net/neoforged/neoforge/common/ModConfigSpec$Builder",
    "net/neoforged/neoforge/common/ModConfigSpec$ConfigValue",
    "net/neoforged/fml/ModList",
    "net/neoforged/fml/ModContainer",
    "net/neoforged/fml/loading/FMLEnvironment",
    "net/minecraft/world/entity/EntityType$Builder",
    "net/minecraft/world/level/block/entity/BlockEntityType$Builder",
}

# Packages and classes that MUST remain fail-closed `signature_only_unbacked`
# because they cross IO, networking, storage, thread-pool, or datagen boundaries.
FORBIDDEN_AUTO_BACKING_PREFIXES: Tuple[str, ...] = (
    "net/minecraft/network/protocol/",
    "net/minecraft/world/level/chunk/storage/",
    "net/minecraft/gametest/",
    "net/minecraft/util/datafix/",
    "net/minecraft/server/network/",
    "net/neoforged/neoforge/network/",
    "net/neoforged/neoforge/data/",
    "com/google/common/io/",
    "com/google/common/reflect/",
    "com/google/common/net/",
    "com/google/common/util/concurrent/",
    "org/apache/commons/lang3/reflect/",
    "org/apache/commons/lang3/concurrent/",
    "com/mojang/authlib/yggdrasil/",
    "com/mojang/authlib/minecraft/",
    "kotlin/reflect/",
    "kotlin/io/",
    "kotlin/concurrent/",
)
FORBIDDEN_AUTO_BACKING_EXACT: Set[str] = {
    "net/minecraft/Util",
    "net/minecraft/network/Connection",
    "net/minecraft/nbt/NbtIo",
    "net/minecraft/world/level/storage/LevelStorageSource",
    "net/minecraft/world/level/storage/LevelStorageSource$LevelStorageAccess",
    "net/minecraft/world/level/storage/PlayerDataStorage",
    "net/minecraft/world/level/storage/DimensionDataStorage",
    "net/minecraft/data/DataGenerator",
    "net/minecraft/data/CachedOutput",
    "net/minecraft/data/DataProvider",
    "net/minecraft/data/HashCache",
    "net/minecraft/data/Main",
}

# Ordered `(ancestor_class, core_delegate_target)` rules for structural
# hierarchy-driven delegation (data-driven from the extracted JVMS class graph).
STRUCTURAL_DELEGATING_ANCESTORS: Tuple[Tuple[str, str], ...] = (
    ("net/minecraft/world/level/block/Block", "net/minecraft/world/level/block/Block"),
    ("net/minecraft/world/item/Item", "net/minecraft/world/item/Item"),
    ("net/minecraft/world/level/block/entity/BlockEntity", "net/minecraft/world/level/block/entity/BlockEntity"),
    ("net/minecraft/world/entity/player/Player", "net/minecraft/world/entity/player/Player"),
    ("net/minecraft/world/entity/LivingEntity", "net/minecraft/world/entity/LivingEntity"),
    ("net/minecraft/world/entity/Entity", "net/minecraft/world/entity/Entity"),
    ("net/minecraft/world/entity/ai/goal/Goal", "net/minecraft/world/entity/LivingEntity"),
    ("net/minecraft/world/level/block/state/StateHolder", "net/minecraft/world/level/block/state/BlockState"),
    ("net/minecraft/world/level/material/Fluid", "net/minecraft/world/level/block/state/BlockState"),
    ("net/minecraft/world/inventory/AbstractContainerMenu", "net/minecraft/world/Container"),
    ("net/minecraft/world/level/chunk/ChunkAccess", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/level/levelgen/feature/Feature", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/level/levelgen/feature/stateproviders/BlockStateProvider", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/level/levelgen/placement/PlacementModifier", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/level/levelgen/structure/Structure", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/level/levelgen/structure/templatesystem/RuleTest", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/level/levelgen/structure/templatesystem/StructureProcessor", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/level/chunk/ChunkGenerator", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/level/biome/BiomeSource", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/level/storage/loot/providers/number/NumberProvider", "net/minecraft/world/level/Level"),
    ("net/minecraft/server/packs/resources/PreparableReloadListener", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/level/saveddata/SavedData", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/item/crafting/Recipe", "net/minecraft/world/item/Item"),
    ("net/minecraft/world/item/crafting/RecipeSerializer", "net/minecraft/world/item/Item"),
    ("net/neoforged/neoforge/fluids/crafting/FluidIngredient", "net/minecraft/world/item/Item"),
    ("net/minecraft/world/effect/MobEffect", "net/minecraft/world/entity/LivingEntity"),
    ("net/minecraft/advancements/CriterionTrigger", "net/minecraft/server/MinecraftServer"),
    ("net/minecraft/world/level/storage/loot/predicates/LootItemCondition", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/level/storage/loot/functions/LootItemFunction", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/level/storage/loot/entries/LootPoolEntryContainer", "net/minecraft/world/level/Level"),
    ("net/minecraft/world/inventory/Slot", "net/minecraft/world/Container"),
)

# Declarative core-facade delegation mapping:
# Each entry maps a Vanilla / NeoForge API class or interface to the clean-room
# `backed_core` boundary it delegates to (`Level`, `Entity`, `LivingEntity`,
# `Player`, `Block`, `Item`, `BlockCapabilityBus`, `RegistryStore`, `MinecraftServer`).
GENERATED_DELEGATING_TARGETS: Dict[str, str] = {
    # Level / world reader facades -> Level
    "net/minecraft/server/level/ServerLevel": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelReader": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelAccessor": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/CommonLevelAccessor": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/ServerLevelAccessor": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/WorldGenLevel": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/BlockGetter": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/BlockAndTintGetter": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/CollisionGetter": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/EntityGetter": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelWriter": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelSimulatedReader": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelSimulatedRW": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/SignalGetter": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelTimeAccess": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelHeightAccessor": "net/minecraft/world/level/Level",
    # Megu server-owned chunk / boss / saved-data / connection / payload / mod-info facades
    "net/minecraft/server/level/ServerChunkCache": "net/minecraft/world/level/Level",
    "net/minecraft/server/level/ServerBossEvent": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/storage/DimensionDataStorage": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/saveddata/SavedData": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/saveddata/SavedData$Factory": "net/minecraft/world/level/Level",
    "net/minecraft/server/network/ServerGamePacketListenerImpl": "net/minecraft/world/entity/player/Player",
    "net/minecraft/server/network/ServerCommonPacketListenerImpl": "net/minecraft/world/entity/player/Player",
    "net/minecraft/server/network/ServerConfigurationPacketListenerImpl": "net/minecraft/world/entity/player/Player",
    "net/minecraft/network/protocol/configuration/ServerConfigurationPacketListener": "net/minecraft/world/entity/player/Player",
    "net/minecraft/server/network/ServerPlayerConnection": "net/minecraft/world/entity/player/Player",
    "net/minecraft/network/protocol/game/ClientboundBlockEntityDataPacket": "net/minecraft/world/level/block/entity/BlockEntity",
    "net/minecraft/network/protocol/game/ClientboundSetActionBarTextPacket": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/protocol/game/ClientboundSystemChatPacket": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/protocol/game/ClientboundSetTitleTextPacket": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/protocol/game/ClientboundSetSubtitleTextPacket": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/protocol/game/ClientboundSoundPacket": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/protocol/game/ClientboundLevelParticlesPacket": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/protocol/game/ClientboundLevelEventPacket": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/protocol/game/DebugPackets": "net/minecraft/world/level/Level",
    "net/minecraft/network/protocol/common/ClientboundCustomPayloadPacket": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/protocol/common/custom/CustomPacketPayload": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/protocol/common/custom/CustomPacketPayload$Type": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/protocol/common/custom/CustomPacketPayload$TypeAndCodec": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/protocol/common/custom/BrandPayload": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/FriendlyByteBuf": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/RegistryFriendlyByteBuf": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/codec/StreamCodec": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/codec/StreamEncoder": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/codec/StreamDecoder": "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/codec/ByteBufCodecs": "net/minecraft/network/protocol/Packet",
    "net/minecraft/SharedConstants": "net/minecraft/server/MinecraftServer",
    "net/minecraft/CrashReport": "net/minecraft/server/MinecraftServer",
    "net/minecraft/CrashReportCategory": "net/minecraft/server/MinecraftServer",
    "net/minecraft/ReportedException": "net/minecraft/server/MinecraftServer",
    "net/minecraft/server/level/ChunkMap": "net/minecraft/world/level/Level",
    "net/minecraft/server/level/DistanceManager": "net/minecraft/world/level/Level",
    "net/minecraft/server/packs/repository/Pack": "net/minecraft/world/level/Level",
    "net/minecraft/server/packs/repository/Pack$ResourcesSupplier": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LocalMobCapCalculator": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LocalMobCapCalculator$MobCounts": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/chunk/PalettedContainer": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/chunk/PalettedContainerRO": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/chunk/PalettedContainer$Configuration": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/chunk/PalettedContainer$Strategy": "net/minecraft/world/level/Level",
    "net/neoforged/neoforge/common/CommonHooks": "net/minecraft/world/level/Level",
    "net/neoforged/neoforge/common/NeoForgeMod": "net/neoforged/fml/ModContainer",
    "net/neoforged/neoforge/common/extensions/ICommonPacketListener": "net/minecraft/world/entity/player/Player",
    "net/neoforged/neoforge/attachment/AttachmentType": "net/neoforged/fml/ModContainer",
    "net/neoforged/neoforge/attachment/AttachmentType$Builder": "net/neoforged/fml/ModContainer",
    "net/neoforged/fml/config/ConfigTracker": "net/neoforged/fml/ModContainer",
    "net/neoforged/neoforgespi/locating/IModFile": "net/neoforged/fml/ModContainer",
    "net/neoforged/neoforgespi/language/IModInfo": "net/neoforged/fml/ModContainer",
    "net/neoforged/neoforge/network/event/RegisterConfigurationTasksEvent": "net/neoforged/bus/api/Event",
    # Entity hierarchy facades -> Entity / LivingEntity / Player
    "net/minecraft/server/level/ServerPlayer": "net/minecraft/world/entity/player/Player",
    "net/minecraft/world/entity/Mob": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/PathfinderMob": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/AgeableMob": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/animal/Animal": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/monster/Monster": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/TamableAnimal": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/NeutralMob": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/OwnableEntity": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/TraceableEntity": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/item/ItemEntity": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/projectile/Projectile": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/projectile/AbstractArrow": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/EntityType": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/ai/goal/GoalSelector": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/ai/navigation/PathNavigation": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/ai/control/MoveControl": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/player/Inventory": "net/minecraft/world/Container",
    # Block / Item / BlockEntity / Properties facades -> Block / Item / BlockState
    "net/minecraft/world/level/block/state/BlockBehaviour": "net/minecraft/world/level/block/Block",
    "net/minecraft/world/level/block/state/BlockBehaviour$Properties": "net/minecraft/world/level/block/Block",
    "net/minecraft/world/level/block/state/BlockBehaviour$BlockStateBase": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/StateHolder": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/StateDefinition": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/StateDefinition$Builder": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/properties/Property": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/properties/BooleanProperty": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/properties/IntegerProperty": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/properties/EnumProperty": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/properties/DirectionProperty": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/state/properties/BlockStateProperties": "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/level/block/Blocks": "net/minecraft/world/level/block/Block",
    "net/minecraft/world/level/block/EntityBlock": "net/minecraft/world/level/block/Block",
    "net/minecraft/world/level/block/entity/BlockEntity": "net/minecraft/world/level/block/entity/BlockEntity",
    "net/minecraft/world/level/block/entity/BlockEntityType": "net/minecraft/world/level/block/entity/BlockEntity",
    "net/minecraft/world/level/block/entity/BlockEntityTicker": "net/minecraft/world/level/block/entity/BlockEntity",
    "net/minecraft/world/item/Item$Properties": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/Items": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/BlockItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/TieredItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/DiggerItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/SwordItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/PickaxeItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/AxeItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/ShovelItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/HoeItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/ArmorItem": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/ItemLike": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/context/UseOnContext": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/context/BlockPlaceContext": "net/minecraft/world/item/Item",
    "net/minecraft/world/Container": "net/minecraft/world/Container",
    "net/minecraft/world/SimpleContainer": "net/minecraft/world/Container",
    "net/minecraft/world/WorldlyContainer": "net/minecraft/world/Container",
    "net/minecraft/world/Clearable": "net/minecraft/world/Container",
    "net/minecraft/world/Nameable": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/MenuProvider": "net/minecraft/world/Container",
    "net/minecraft/world/SimpleMenuProvider": "net/minecraft/world/Container",
    # Capability facades -> BlockCapabilityBus
    "net/neoforged/neoforge/items/IItemHandler": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/items/IItemHandlerModifiable": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/items/ItemStackHandler": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/fluids/capability/IFluidHandler": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/fluids/capability/IFluidHandlerItem": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/fluids/capability/templates/FluidTank": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/energy/IEnergyStorage": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/energy/EnergyStorage": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/Capabilities": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/Capabilities$ItemHandler": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/Capabilities$FluidHandler": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/Capabilities$EnergyStorage": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/BlockCapability": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/EntityCapability": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/ItemCapability": "net/megu/neoforge/BlockCapabilityBus",
    "net/neoforged/neoforge/capabilities/RegisterCapabilitiesEvent": "net/megu/neoforge/BlockCapabilityBus",
    # Registry & DeferredRegister facades -> Registry / BuiltInRegistries
    "net/minecraft/core/Registry": "net/minecraft/core/Registry",
    "net/minecraft/core/WritableRegistry": "net/minecraft/core/Registry",
    "net/minecraft/core/DefaultedRegistry": "net/minecraft/core/Registry",
    "net/minecraft/core/MappedRegistry": "net/minecraft/core/Registry",
    "net/minecraft/core/registries/BuiltInRegistries": "net/minecraft/core/Registry",
    "net/minecraft/core/Holder": "net/minecraft/core/Registry",
    "net/minecraft/core/Holder$Reference": "net/minecraft/core/Registry",
    "net/minecraft/core/Holder$Direct": "net/minecraft/core/Registry",
    "net/minecraft/core/HolderSet": "net/minecraft/core/Registry",
    "net/minecraft/core/HolderLookup": "net/minecraft/core/Registry",
    "net/minecraft/core/HolderLookup$Provider": "net/minecraft/core/Registry",
    "net/minecraft/core/HolderLookup$RegistryLookup": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/DeferredRegister": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/DeferredRegister$Blocks": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/DeferredRegister$Items": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/DeferredHolder": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/DeferredBlock": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/DeferredItem": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/RegisterEvent": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/NeoForgeRegistries": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/NeoForgeRegistries$Keys": "net/minecraft/core/Registry",
    "net/neoforged/neoforge/registries/RegistryBuilder": "net/minecraft/core/Registry",
    "net/minecraft/server/packs/resources/SimpleJsonResourceReloadListener": "net/minecraft/world/level/Level",
    "net/minecraft/server/packs/resources/SimplePreparableReloadListener": "net/minecraft/world/level/Level",
    "net/minecraft/server/packs/resources/ResourceManager": "net/minecraft/world/level/Level",
    "net/minecraft/server/packs/resources/Resource": "net/minecraft/world/level/Level",
    "net/neoforged/neoforge/fluids/crafting/FluidIngredient": "net/minecraft/world/item/Item",
    "net/neoforged/neoforge/fluids/crafting/SizedFluidIngredient": "net/minecraft/world/item/Item",
    # Server / Command facades -> MinecraftServer / CommandSourceStack
    "net/minecraft/server/MinecraftServer": "net/minecraft/server/MinecraftServer",
    "net/minecraft/server/dedicated/DedicatedServer": "net/minecraft/server/MinecraftServer",
    "net/minecraft/server/players/PlayerList": "net/minecraft/server/MinecraftServer",
    "net/minecraft/commands/CommandSourceStack": "net/minecraft/commands/CommandSourceStack",
    "net/minecraft/commands/CommandSource": "net/minecraft/commands/CommandSourceStack",
    "net/minecraft/commands/Commands": "net/minecraft/commands/CommandSourceStack",
    "net/minecraft/commands/Commands$CommandSelection": "net/minecraft/commands/CommandSourceStack",
    "net/minecraft/commands/CommandBuildContext": "net/minecraft/commands/CommandSourceStack",
    # Server game rules / chat codecs / recipes / loot / effects / enchantments / tags / components / audio / hit results / common model data
    "net/minecraft/world/level/GameRules": "net/minecraft/server/MinecraftServer",
    "net/minecraft/world/level/GameRules$Key": "net/minecraft/server/MinecraftServer",
    "net/minecraft/world/level/GameRules$Value": "net/minecraft/server/MinecraftServer",
    "net/minecraft/world/level/GameRules$BooleanValue": "net/minecraft/server/MinecraftServer",
    "net/minecraft/world/level/GameRules$IntegerValue": "net/minecraft/server/MinecraftServer",
    "net/minecraft/network/chat/ComponentSerialization": "net/minecraft/network/chat/Component",
    "net/minecraft/network/chat/HoverEvent": "net/minecraft/network/chat/Component",
    "net/minecraft/network/chat/HoverEvent$Action": "net/minecraft/network/chat/Component",
    "net/minecraft/network/chat/ClickEvent": "net/minecraft/network/chat/Component",
    "net/minecraft/network/chat/ClickEvent$Action": "net/minecraft/network/chat/Component",
    "net/minecraft/world/item/crafting/RecipeType": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/crafting/RecipeManager": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/crafting/RecipeHolder": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/crafting/Ingredient": "net/minecraft/world/item/Item",
    "net/minecraft/world/level/storage/loot/LootTable": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/storage/loot/LootContext": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/storage/loot/LootParams": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/storage/loot/LootParams$Builder": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/storage/loot/parameters/LootContextParams": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/storage/loot/parameters/LootContextParamSets": "net/minecraft/world/level/Level",
    "net/minecraft/world/effect/MobEffects": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/effect/MobEffectInstance": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/effect/MobEffectCategory": "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/item/enchantment/Enchantment": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/enchantment/Enchantments": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/enchantment/EnchantmentHelper": "net/minecraft/world/item/Item",
    "net/minecraft/world/item/enchantment/ItemEnchantments": "net/minecraft/world/item/Item",
    "net/minecraft/tags/TagKey": "net/minecraft/core/Registry",
    "net/minecraft/tags/BlockTags": "net/minecraft/core/Registry",
    "net/minecraft/tags/ItemTags": "net/minecraft/core/Registry",
    "net/minecraft/tags/EntityTypeTags": "net/minecraft/core/Registry",
    "net/minecraft/tags/FluidTags": "net/minecraft/core/Registry",
    "net/minecraft/tags/BiomeTags": "net/minecraft/core/Registry",
    "net/minecraft/tags/DamageTypeTags": "net/minecraft/core/Registry",
    "net/minecraft/core/component/DataComponentType": "net/minecraft/world/item/Item",
    "net/minecraft/core/component/DataComponents": "net/minecraft/world/item/Item",
    "net/minecraft/core/component/DataComponentMap": "net/minecraft/world/item/Item",
    "net/minecraft/core/component/DataComponentPatch": "net/minecraft/world/item/Item",
    "net/minecraft/core/component/PatchedDataComponentMap": "net/minecraft/world/item/Item",
    "net/minecraft/sounds/SoundEvent": "net/minecraft/world/level/Level",
    "net/minecraft/sounds/SoundEvents": "net/minecraft/world/level/Level",
    "net/minecraft/sounds/SoundSource": "net/minecraft/world/level/Level",
    "net/minecraft/world/phys/HitResult": "net/minecraft/world/level/Level",
    "net/minecraft/world/phys/BlockHitResult": "net/minecraft/world/level/Level",
    "net/minecraft/world/phys/EntityHitResult": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/ClipContext": "net/minecraft/world/level/Level",
    "net/minecraft/world/inventory/MenuType": "net/minecraft/world/Container",
    "net/minecraft/world/inventory/ContainerData": "net/minecraft/world/Container",
    "net/minecraft/world/inventory/SimpleContainerData": "net/minecraft/world/Container",
    "net/minecraft/world/inventory/ContainerLevelAccess": "net/minecraft/world/Container",
    "net/minecraft/world/level/saveddata/SavedData$Factory": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/biome/Biome": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/biome/Biomes": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/dimension/DimensionType": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/chunk/LevelChunk": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/chunk/ProtoChunk": "net/minecraft/world/level/Level",
    "net/minecraft/world/level/chunk/status/ChunkStatus": "net/minecraft/world/level/Level",
    "net/minecraft/world/entity/EntitySelector": "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/ai/targeting/TargetingConditions": "net/minecraft/world/entity/LivingEntity",
    "net/neoforged/neoforge/client/model/data/ModelData": "net/minecraft/world/level/block/entity/BlockEntity",
    "net/neoforged/neoforge/client/model/data/ModelData$Builder": "net/minecraft/world/level/block/entity/BlockEntity",
    "net/neoforged/neoforge/client/model/data/ModelProperty": "net/minecraft/world/level/block/entity/BlockEntity",
    # DirectBatchBridge S3 batching boundary
    "net/megu/neoforge/DirectBatchBridge": "net/megu/neoforge/DirectBatchBridge",
}

PRIMITIVE_DESCS = {
    "boolean": "Z",
    "byte": "B",
    "char": "C",
    "short": "S",
    "int": "I",
    "long": "J",
    "float": "F",
    "double": "D",
    "void": "V",
}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


@dataclass
class ExtractedMethodFacts:
    sig: str
    is_public_or_protected: bool
    is_synthetic: bool
    is_native: bool
    is_abstract: bool
    has_code: bool
    bad_opcodes: bool = False
    invokedynamic_unsafe: bool = False
    called_methods: Set[Tuple[str, str, str]] = field(default_factory=set)  # (owner, name, desc)
    referenced_fields: Set[Tuple[str, str, str]] = field(default_factory=set)  # (owner, name, desc)
    referenced_owners: Set[str] = field(default_factory=set)


@dataclass
class ExtractedClass:
    name: str
    super_class: Optional[str]
    interfaces: List[str]
    access_flags: int
    methods: List[str] = field(default_factory=list)
    fields: List[str] = field(default_factory=list)
    at_fields: List[str] = field(default_factory=list)
    enum_constants: List[str] = field(default_factory=list)
    record_components: List[Tuple[str, str]] = field(default_factory=list)
    client_only: bool = False
    source_jar: str = ""
    method_facts: Dict[str, ExtractedMethodFacts] = field(default_factory=dict)


class ProguardMapper:
    """Remap obfuscated Vanilla 1.21.1 `.class` symbols to official Mojang names."""

    def __init__(self, path: Path) -> None:
        self.path = path
        self.obf_to_named: Dict[str, str] = {}
        self.named_to_obf: Dict[str, str] = {}
        self.methods: Dict[str, Dict[Tuple[str, str], str]] = {}
        self.fields: Dict[str, Dict[Tuple[str, str], str]] = {}
        self.obf_parents: Dict[str, Tuple[str, ...]] = {}
        self._method_cache: Dict[Tuple[str, str, str], str] = {}
        self._field_cache: Dict[Tuple[str, str, str], str] = {}
        self._load(path)

    def register_obf_hierarchy(self, obf_this: str, obf_super: str, obf_ifaces: Sequence[str]) -> None:
        parents = tuple(p for p in (obf_super, *obf_ifaces) if p and p != "java/lang/Object")
        if parents:
            self.obf_parents[obf_this] = parents
            self._method_cache.clear()
            self._field_cache.clear()

    def _load(self, path: Path) -> None:
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
        # Pass 1: class map (obf internal -> named internal).
        for line in lines:
            if not line or line.startswith("#") or line[0] == " " or " -> " not in line:
                continue
            named, obf = line.split(" -> ", 1)
            named_int = named.strip().replace(".", "/")
            obf_int = obf.strip().rstrip(":").replace(".", "/")
            self.obf_to_named[obf_int] = named_int
            self.named_to_obf[named_int] = obf_int
        if not self.obf_to_named:
            raise ValueError(f"ProGuard mapping file contains no class entries: {path}")

        # Pass 2: field & method maps keyed by (obf_class, obf_name, obf_desc).
        current_obf: Optional[str] = None
        for line in lines:
            if not line or line.startswith("#"):
                continue
            if line[0] != " ":
                if " -> " in line:
                    current_obf = line.split(" -> ", 1)[1].strip().rstrip(":").replace(".", "/")
                else:
                    current_obf = None
                continue
            if current_obf is None or "->" not in line:
                continue
            left, right = line.strip().rsplit("->", 1)
            left = left.strip()
            obf_member = right.strip()
            if "(" in left:
                head, tail = left.split("(", 1)
                ret_t, _, named_method = head.rpartition(" ")
                if not ret_t or not named_method:
                    continue
                params_raw = tail.rstrip(")")
                params = [p.strip() for p in params_raw.split(",") if p.strip()]
                obf_desc = "(" + "".join(self._type_to_obf_desc(p) for p in params) + ")" + self._type_to_obf_desc(ret_t)
                self.methods.setdefault(current_obf, {})[(obf_member, obf_desc)] = named_method
            else:
                decl_t, _, named_field = left.rpartition(" ")
                if not decl_t or not named_field:
                    continue
                obf_desc = self._type_to_obf_desc(decl_t)
                self.fields.setdefault(current_obf, {})[(obf_member, obf_desc)] = named_field

    def _type_to_obf_desc(self, java_type: str) -> str:
        t = re.sub(r"^\d+:\d+:", "", java_type.strip())
        dims = 0
        while t.endswith("[]"):
            dims += 1
            t = t[:-2]
        prefix = "[" * dims
        if t in PRIMITIVE_DESCS:
            return prefix + PRIMITIVE_DESCS[t]
        internal = t.replace(".", "/")
        obf = self.named_to_obf.get(internal, internal)
        return f"{prefix}L{obf};"

    def map_class(self, obf_internal: str) -> str:
        if obf_internal.startswith("["):
            return self.map_descriptor(obf_internal)
        return self.obf_to_named.get(obf_internal, obf_internal)

    def map_descriptor(self, desc: str) -> str:
        out: List[str] = []
        i = 0
        n = len(desc)
        while i < n:
            ch = desc[i]
            if ch == "L":
                end = desc.find(";", i + 1)
                if end == -1:
                    out.append(desc[i:])
                    break
                cls = desc[i + 1 : end]
                out.append("L")
                out.append(self.obf_to_named.get(cls, cls))
                out.append(";")
                i = end + 1
            else:
                out.append(ch)
                i += 1
        return "".join(out)

    def map_method(self, obf_owner: str, obf_name: str, obf_desc: str) -> Tuple[str, str]:
        if obf_name in ("<init>", "<clinit>"):
            return obf_name, self.map_descriptor(obf_desc)
        key = (obf_owner, obf_name, obf_desc)
        named = self._method_cache.get(key)
        if named is None:
            direct = self.methods.get(obf_owner, {}).get((obf_name, obf_desc))
            if direct is not None:
                named = direct
            elif self.obf_parents:
                visited: Set[str] = {obf_owner}
                q: deque[str] = deque(self.obf_parents.get(obf_owner, ()))
                found: Optional[str] = None
                while q:
                    cur = q.popleft()
                    if cur in visited:
                        continue
                    visited.add(cur)
                    hit = self.methods.get(cur, {}).get((obf_name, obf_desc))
                    if hit is not None:
                        found = hit
                        break
                    for par in self.obf_parents.get(cur, ()):
                        if par not in visited:
                            q.append(par)
                named = found if found is not None else obf_name
            else:
                named = obf_name
            self._method_cache[key] = named
        return named, self.map_descriptor(obf_desc)

    def map_field(self, obf_owner: str, obf_name: str, obf_desc: str) -> Tuple[str, str]:
        key = (obf_owner, obf_name, obf_desc)
        named = self._field_cache.get(key)
        if named is None:
            direct = self.fields.get(obf_owner, {}).get((obf_name, obf_desc))
            if direct is not None:
                named = direct
            elif self.obf_parents:
                visited: Set[str] = {obf_owner}
                q: deque[str] = deque(self.obf_parents.get(obf_owner, ()))
                found: Optional[str] = None
                while q:
                    cur = q.popleft()
                    if cur in visited:
                        continue
                    visited.add(cur)
                    hit = self.fields.get(cur, {}).get((obf_name, obf_desc))
                    if hit is not None:
                        found = hit
                        break
                    for par in self.obf_parents.get(cur, ()):
                        if par not in visited:
                            q.append(par)
                named = found if found is not None else obf_name
            else:
                named = obf_name
            self._field_cache[key] = named
        return named, self.map_descriptor(obf_desc)


def parse_class_bytes(
    data: bytes,
    mapper: Optional[ProguardMapper] = None,
    source_jar: str = "",
) -> Optional[ExtractedClass]:
    """Parse one JVMS §4 `.class` buffer with zero external dependencies."""
    if len(data) < 24 or struct.unpack_from(">I", data, 0)[0] != 0xCAFEBABE:
        return None
    pos = 8
    cp_count = struct.unpack_from(">H", data, pos)[0]
    pos += 2
    cp: List[Optional[Tuple[int, object]]] = [None] * cp_count
    i = 1
    while i < cp_count:
        tag = data[pos]
        pos += 1
        if tag == 1:  # Utf8
            length = struct.unpack_from(">H", data, pos)[0]
            pos += 2
            raw = data[pos : pos + length]
            pos += length
            cp[i] = (tag, raw.decode("utf-8", errors="replace"))
        elif tag in (3, 4):  # Integer / Float
            cp[i] = (tag, struct.unpack_from(">I", data, pos)[0])
            pos += 4
        elif tag in (5, 6):  # Long / Double
            cp[i] = (tag, struct.unpack_from(">Q", data, pos)[0])
            pos += 8
            i += 2
            continue
        elif tag in (7, 8, 16, 19, 20):  # Class, String, MethodType, Module, Package
            cp[i] = (tag, struct.unpack_from(">H", data, pos)[0])
            pos += 2
        elif tag in (9, 10, 11, 12, 17, 18):  # Refs, NameAndType, Dynamic, InvokeDynamic
            cp[i] = (tag, struct.unpack_from(">HH", data, pos))
            pos += 4
        elif tag == 15:  # MethodHandle
            cp[i] = (tag, (data[pos], struct.unpack_from(">H", data, pos + 1)[0]))
            pos += 3
        else:
            return None
        i += 1

    def cp_utf8(idx: int) -> str:
        if 0 < idx < cp_count and cp[idx] is not None and cp[idx][0] == 1:
            return str(cp[idx][1])
        return ""

    def cp_class(idx: int) -> str:
        if 0 < idx < cp_count and cp[idx] is not None and cp[idx][0] == 7:
            return cp_utf8(int(cp[idx][1]))
        return ""

    access_flags, this_idx, super_idx = struct.unpack_from(">HHH", data, pos)
    pos += 6
    obf_this = cp_class(this_idx)
    if not obf_this:
        return None
    # Skip package-info and module-info
    if obf_this.endswith("/package-info") or obf_this == "module-info":
        return None

    obf_super = cp_class(super_idx) if super_idx else ""
    iface_count = struct.unpack_from(">H", data, pos)[0]
    pos += 2
    obf_ifaces = [cp_class(struct.unpack_from(">H", data, pos + 2 * k)[0]) for k in range(iface_count)]
    pos += 2 * iface_count

    mapped_this = mapper.map_class(obf_this) if mapper else obf_this
    mapped_super = (
        (mapper.map_class(obf_super) if mapper else obf_super) if obf_super else None
    )
    mapped_ifaces = sorted(
        {mapper.map_class(ifc) if mapper else ifc for ifc in obf_ifaces if ifc}
    )

    is_enum = bool(access_flags & ACC_ENUM)
    is_record = mapped_super == "java/lang/Record"

    # Fields (record both public/protected fields and AT-widenable non-public fields)
    field_count = struct.unpack_from(">H", data, pos)[0]
    pos += 2
    fields_out: List[str] = []
    at_fields_out: List[str] = []
    enum_constants: List[str] = []
    for _ in range(field_count):
        f_flags, f_name_idx, f_desc_idx, f_attr_count = struct.unpack_from(">HHHH", data, pos)
        pos += 8
        for _a in range(f_attr_count):
            _, attr_len = struct.unpack_from(">HI", data, pos)
            pos += 6 + attr_len
        if f_flags & ACC_SYNTHETIC:
            continue
        f_name = cp_utf8(f_name_idx)
        f_desc = cp_utf8(f_desc_idx)
        if not f_name or not f_desc:
            continue
        m_name, m_desc = (
            mapper.map_field(obf_this, f_name, f_desc) if mapper else (f_name, f_desc)
        )
        if f_flags & (ACC_PUBLIC | ACC_PROTECTED):
            fields_out.append(f"{m_name}:{m_desc}")
            if is_enum and (f_flags & ACC_ENUM):
                enum_constants.append(m_name)
        else:
            at_fields_out.append(f"{m_name}:{m_desc}")

    def cp_name_and_type(idx: int) -> Tuple[str, str]:
        if 0 < idx < cp_count and cp[idx] is not None and cp[idx][0] == 12:
            n_idx, d_idx = cp[idx][1]  # type: ignore[misc]
            return cp_utf8(int(n_idx)), cp_utf8(int(d_idx))
        return "", ""

    def cp_member_ref(idx: int) -> Tuple[str, str, str]:
        if 0 < idx < cp_count and cp[idx] is not None and cp[idx][0] in (9, 10, 11):
            c_idx, nat_idx = cp[idx][1]  # type: ignore[misc]
            owner = cp_class(int(c_idx))
            mname, mdesc = cp_name_and_type(int(nat_idx))
            return owner, mname, mdesc
        return "", "", ""

    def map_owner_name(raw_owner: str) -> str:
        if not raw_owner:
            return ""
        if raw_owner.startswith("["):
            return mapper.map_descriptor(raw_owner) if mapper else raw_owner
        return mapper.map_class(raw_owner) if mapper else raw_owner

    # Methods (collect raw Code payloads & exception_table catch types for bytecode verification)
    method_count = struct.unpack_from(">H", data, pos)[0]
    pos += 2
    methods_out: List[str] = []
    raw_method_codes: List[Tuple[ExtractedMethodFacts, Optional[bytes], List[str], List[int]]] = []
    for _ in range(method_count):
        m_flags, m_name_idx, m_desc_idx, m_attr_count = struct.unpack_from(">HHHH", data, pos)
        pos += 8
        code_bytes: Optional[bytes] = None
        exn_catch_classes: List[str] = []
        for _a in range(m_attr_count):
            a_name_idx, attr_len = struct.unpack_from(">HI", data, pos)
            a_start = pos + 6
            pos = a_start + attr_len
            if cp_utf8(a_name_idx) == "Code" and attr_len >= 12 and pos <= len(data):
                code_len = struct.unpack_from(">I", data, a_start + 4)[0]
                code_end = a_start + 8 + code_len
                if code_end + 2 <= pos:
                    code_bytes = data[a_start + 8 : code_end]
                    exn_len = struct.unpack_from(">H", data, code_end)[0]
                    epos = code_end + 2
                    for _e in range(exn_len):
                        if epos + 8 > pos:
                            break
                        catch_idx = struct.unpack_from(">H", data, epos + 6)[0]
                        epos += 8
                        if catch_idx != 0:
                            c_raw = cp_class(catch_idx)
                            if c_raw:
                                exn_catch_classes.append(map_owner_name(c_raw))
        m_name = cp_utf8(m_name_idx)
        m_desc = cp_utf8(m_desc_idx)
        if not m_name or not m_desc:
            continue
        mapped_name, mapped_desc = (
            mapper.map_method(obf_this, m_name, m_desc) if mapper else (m_name, m_desc)
        )
        sig = f"{mapped_name}{mapped_desc}"
        is_pub_prot = bool(m_flags & (ACC_PUBLIC | ACC_PROTECTED))
        is_synth = bool(m_flags & ACC_SYNTHETIC)
        if is_pub_prot and not is_synth and m_name != "<clinit>":
            methods_out.append(sig)
        facts = ExtractedMethodFacts(
            sig=sig,
            is_public_or_protected=is_pub_prot,
            is_synthetic=is_synth,
            is_native=bool(m_flags & ACC_NATIVE),
            is_abstract=bool(m_flags & ACC_ABSTRACT),
            has_code=code_bytes is not None,
        )
        raw_method_codes.append((facts, code_bytes, exn_catch_classes, []))

    # Class attributes: inspect Record components, BootstrapMethods, and @OnlyIn(CLIENT)
    class_attr_count = struct.unpack_from(">H", data, pos)[0]
    pos += 2
    record_components: List[Tuple[str, str]] = []
    bootstrap_methods: List[Tuple[int, List[int]]] = []
    client_only = (
        mapped_this.startswith("net/minecraft/client/")
        or mapped_this.startswith("com/mojang/blaze3d/")
        or (
            "/client/" in mapped_this
            and not mapped_this.startswith("net/neoforged/neoforge/client/model/generators/")
            and not mapped_this.startswith("net/neoforged/neoforge/client/model/data/")
        )
    )
    for _ in range(class_attr_count):
        if pos + 6 > len(data):
            break
        a_name_idx, a_len = struct.unpack_from(">HI", data, pos)
        pos += 6
        a_start = pos
        a_end = pos + a_len
        a_name = cp_utf8(a_name_idx)
        if a_name == "Record" and is_record and a_end <= len(data):
            rpos = a_start
            comp_count = struct.unpack_from(">H", data, rpos)[0]
            rpos += 2
            for _c in range(comp_count):
                if rpos + 6 > a_end:
                    break
                c_name_idx, c_desc_idx, c_attrs = struct.unpack_from(">HHH", data, rpos)
                rpos += 6
                for _ca in range(c_attrs):
                    if rpos + 6 > a_end:
                        break
                    _, ca_len = struct.unpack_from(">HI", data, rpos)
                    rpos += 6 + ca_len
                c_name = cp_utf8(c_name_idx)
                c_desc = cp_utf8(c_desc_idx)
                if mapper:
                    c_name, c_desc = mapper.map_field(obf_this, c_name, c_desc)
                if c_name and c_desc:
                    record_components.append((c_name, c_desc))
        elif a_name == "BootstrapMethods" and a_end <= len(data) and a_len >= 2:
            bpos = a_start
            num_bsm = struct.unpack_from(">H", data, bpos)[0]
            bpos += 2
            for _b in range(num_bsm):
                if bpos + 4 > a_end:
                    break
                bsm_ref, num_args = struct.unpack_from(">HH", data, bpos)
                bpos += 4
                if bpos + 2 * num_args > a_end:
                    break
                b_args = [
                    struct.unpack_from(">H", data, bpos + 2 * k)[0]
                    for k in range(num_args)
                ]
                bpos += 2 * num_args
                bootstrap_methods.append((bsm_ref, b_args))
        elif a_name == "RuntimeVisibleAnnotations" and a_end <= len(data):
            # Detect @OnlyIn(Dist.CLIENT) / @Environment(EnvType.CLIENT)
            rva_bytes = data[a_start:a_end]
            if _annotations_mark_client_only(rva_bytes, cp_utf8):
                client_only = True
        pos = a_end

    # Linear JVMS bytecode scan per method for co-inductive bytecode verification
    method_facts: Dict[str, ExtractedMethodFacts] = {}
    for facts, code_bytes, exn_catch_classes, _ in raw_method_codes:
        facts.referenced_owners.update(exn_catch_classes)
        if code_bytes is not None:
            _scan_method_code_facts(
                code_bytes,
                cp,
                cp_count,
                cp_class,
                cp_member_ref,
                bootstrap_methods,
                mapper,
                map_owner_name,
                facts,
            )
        method_facts[facts.sig] = facts

    return ExtractedClass(
        name=mapped_this,
        super_class=mapped_super,
        interfaces=mapped_ifaces,
        access_flags=access_flags,
        methods=sorted(set(methods_out)),
        fields=sorted(set(fields_out)),
        at_fields=sorted(set(at_fields_out)),
        enum_constants=enum_constants,
        record_components=record_components,
        client_only=client_only,
        source_jar=source_jar,
        method_facts=method_facts,
    )


def _scan_method_code_facts(
    code: bytes,
    cp: List[Optional[Tuple[int, object]]],
    cp_count: int,
    cp_class,
    cp_member_ref,
    bootstrap_methods: List[Tuple[int, List[int]]],
    mapper: Optional[ProguardMapper],
    map_owner_name,
    facts: ExtractedMethodFacts,
) -> None:
    """Linear JVMS §6.5 instruction walk collecting exact opcodes & symbolic refs."""
    n = len(code)
    pc = 0
    while pc < n:
        op = code[pc]
        if op not in TIER2_199_OPCODES:
            facts.bad_opcodes = True
            return
        if op in (0x10, 0x15, 0x16, 0x17, 0x18, 0x19, 0x36, 0x37, 0x38, 0x39, 0x3A, 0xBC):
            pc += 2
        elif op == 0x12:  # ldc
            if pc + 2 > n:
                facts.bad_opcodes = True
                return
            idx = code[pc + 1]
            if 0 < idx < cp_count and cp[idx] is not None and cp[idx][0] == 7:
                c_raw = cp_class(idx)
                if c_raw:
                    facts.referenced_owners.add(map_owner_name(c_raw))
            pc += 2
        elif op in (0x13, 0x14):  # ldc_w / ldc2_w
            if pc + 3 > n:
                facts.bad_opcodes = True
                return
            idx = struct.unpack_from(">H", code, pc + 1)[0]
            if 0 < idx < cp_count and cp[idx] is not None:
                if cp[idx][0] == 7:
                    c_raw = cp_class(idx)
                    if c_raw:
                        facts.referenced_owners.add(map_owner_name(c_raw))
                elif cp[idx][0] in (15, 16, 17):  # MethodHandle / MethodType / Dynamic
                    facts.invokedynamic_unsafe = True
            pc += 3
        elif op in (0x11, 0x84, 0x99, 0x9A, 0x9B, 0x9C, 0x9D, 0x9E, 0x9F, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xC6, 0xC7):
            pc += 3
        elif op in (0xB2, 0xB3, 0xB4, 0xB5):  # getstatic/putstatic/getfield/putfield
            if pc + 3 > n:
                facts.bad_opcodes = True
                return
            idx = struct.unpack_from(">H", code, pc + 1)[0]
            owner, fname, fdesc = cp_member_ref(idx)
            if owner:
                m_owner = map_owner_name(owner)
                m_name, m_desc = (
                    mapper.map_field(owner, fname, fdesc) if mapper else (fname, fdesc)
                )
                facts.referenced_fields.add((m_owner, m_name, m_desc))
                facts.referenced_owners.add(m_owner)
            pc += 3
        elif op in (0xB6, 0xB7, 0xB8, 0xB9):  # invokevirtual/special/static/interface
            step = 5 if op == 0xB9 else 3
            if pc + step > n:
                facts.bad_opcodes = True
                return
            idx = struct.unpack_from(">H", code, pc + 1)[0]
            owner, mname, mdesc = cp_member_ref(idx)
            if owner:
                m_owner = map_owner_name(owner)
                m_name, m_desc = (
                    mapper.map_method(owner, mname, mdesc) if mapper else (mname, mdesc)
                )
                facts.called_methods.add((m_owner, m_name, m_desc))
                facts.referenced_owners.add(m_owner)
            pc += step
        elif op == 0xBA:  # invokedynamic
            if pc + 5 > n:
                facts.bad_opcodes = True
                return
            idx = struct.unpack_from(">H", code, pc + 1)[0]
            if 0 < idx < cp_count and cp[idx] is not None and cp[idx][0] == 18:
                bsm_idx, _nat_idx = cp[idx][1]  # type: ignore[misc]
                if 0 <= int(bsm_idx) < len(bootstrap_methods):
                    bsm_mh_idx, b_args = bootstrap_methods[int(bsm_idx)]
                    if 0 < bsm_mh_idx < cp_count and cp[bsm_mh_idx] is not None and cp[bsm_mh_idx][0] == 15:
                        _rk, ref_idx = cp[bsm_mh_idx][1]  # type: ignore[misc]
                        b_owner, b_name, _ = cp_member_ref(int(ref_idx))
                        if (b_owner, b_name) not in SAFE_INVOKEDYNAMIC_BOOTSTRAPS:
                            facts.invokedynamic_unsafe = True
                        elif b_owner == "java/lang/invoke/LambdaMetafactory":
                            # Reject FLAG_SERIALIZABLE on altMetafactory and trace implMethod!
                            if b_name == "altMetafactory" and len(b_args) >= 4:
                                f_idx = b_args[3]
                                if 0 < f_idx < cp_count and cp[f_idx] is not None and cp[f_idx][0] == 3:
                                    if int(cp[f_idx][1]) & 1:  # type: ignore[arg-type]
                                        facts.invokedynamic_unsafe = True
                            if len(b_args) >= 2:
                                mh_i = b_args[1]
                                if 0 < mh_i < cp_count and cp[mh_i] is not None and cp[mh_i][0] == 15:
                                    _irk, iref = cp[mh_i][1]  # type: ignore[misc]
                                    io, im, idesc = cp_member_ref(int(iref))
                                    if io:
                                        m_io = map_owner_name(io)
                                        m_im, m_id = (
                                            mapper.map_method(io, im, idesc)
                                            if mapper
                                            else (im, idesc)
                                        )
                                        facts.called_methods.add((m_io, m_im, m_id))
                                        facts.referenced_owners.add(m_io)
                    else:
                        facts.invokedynamic_unsafe = True
                else:
                    facts.invokedynamic_unsafe = True
            else:
                facts.invokedynamic_unsafe = True
            pc += 5
        elif op in (0xBB, 0xBD, 0xC0, 0xC1):  # new / anewarray / checkcast / instanceof
            if pc + 3 > n:
                facts.bad_opcodes = True
                return
            idx = struct.unpack_from(">H", code, pc + 1)[0]
            c_raw = cp_class(idx)
            if c_raw:
                facts.referenced_owners.add(map_owner_name(c_raw))
            pc += 3
        elif op == 0xC5:  # multianewarray
            if pc + 4 > n:
                facts.bad_opcodes = True
                return
            idx = struct.unpack_from(">H", code, pc + 1)[0]
            c_raw = cp_class(idx)
            if c_raw:
                facts.referenced_owners.add(map_owner_name(c_raw))
            pc += 4
        elif op == 0xC4:  # wide
            if pc + 4 > n:
                facts.bad_opcodes = True
                return
            sub = code[pc + 1]
            if sub == 0x84:
                pc += 6
            elif sub in (0x15, 0x16, 0x17, 0x18, 0x19, 0x36, 0x37, 0x38, 0x39, 0x3A):
                pc += 4
            else:
                facts.bad_opcodes = True
                return
        elif op == 0xC8:  # goto_w
            pc += 5
        elif op == 0xAA:  # tableswitch
            pad = (4 - ((pc + 1) % 4)) % 4
            base = pc + 1 + pad
            if base + 12 > n:
                facts.bad_opcodes = True
                return
            _def, low, high = struct.unpack_from(">iii", code, base)
            if high < low or (high - low) > 65536:
                facts.bad_opcodes = True
                return
            pc = base + 12 + 4 * (high - low + 1)
        elif op == 0xAB:  # lookupswitch
            pad = (4 - ((pc + 1) % 4)) % 4
            base = pc + 1 + pad
            if base + 8 > n:
                facts.bad_opcodes = True
                return
            _def, npairs = struct.unpack_from(">ii", code, base)
            if npairs < 0 or npairs > 65536:
                facts.bad_opcodes = True
                return
            pc = base + 8 + 8 * npairs
        else:
            pc += 1


def _annotations_mark_client_only(buf: bytes, cp_utf8) -> bool:
    if len(buf) < 2:
        return False
    pos = 2
    num_ann = struct.unpack_from(">H", buf, 0)[0]
    for _ in range(num_ann):
        if pos + 4 > len(buf):
            return False
        type_idx, num_pairs = struct.unpack_from(">HH", buf, pos)
        pos += 4
        ann_desc = cp_utf8(type_idx)
        is_dist_ann = ann_desc in (
            "Lnet/neoforged/api/distmarker/OnlyIn;",
            "Lnet/fabricmc/api/Environment;",
        )
        for _p in range(num_pairs):
            if pos + 2 > len(buf):
                return False
            pos += 2  # element_name_index
            val_ok, is_client, pos = _scan_element_value(buf, pos, cp_utf8)
            if not val_ok:
                return False
            if is_dist_ann and is_client:
                return True
    return False


def _scan_element_value(buf: bytes, pos: int, cp_utf8) -> Tuple[bool, bool, int]:
    if pos >= len(buf):
        return False, False, pos
    tag = chr(buf[pos])
    pos += 1
    if tag in "BCDFIJSZs":
        return (pos + 2 <= len(buf)), False, pos + 2
    if tag == "e":
        if pos + 4 > len(buf):
            return False, False, pos
        _, const_idx = struct.unpack_from(">HH", buf, pos)
        return True, cp_utf8(const_idx) == "CLIENT", pos + 4
    if tag == "c":
        return (pos + 2 <= len(buf)), False, pos + 2
    if tag == "@":
        if pos + 4 > len(buf):
            return False, False, pos
        _, npairs = struct.unpack_from(">HH", buf, pos)
        pos += 4
        for _ in range(npairs):
            pos += 2
            ok, _, pos = _scan_element_value(buf, pos, cp_utf8)
            if not ok:
                return False, False, pos
        return True, False, pos
    if tag == "[":
        if pos + 2 > len(buf):
            return False, False, pos
        cnt = struct.unpack_from(">H", buf, pos)[0]
        pos += 2
        saw_client = False
        for _ in range(cnt):
            ok, cl, pos = _scan_element_value(buf, pos, cp_utf8)
            if not ok:
                return False, False, pos
            saw_client = saw_client or cl
        return True, saw_client, pos
    return False, False, pos


def extract_jar_classes(
    jar_path: Path,
    mapper: Optional[ProguardMapper] = None,
    allowed_prefixes: Optional[Tuple[str, ...]] = None,
    client_only_out: Optional[Set[str]] = None,
) -> Dict[str, ExtractedClass]:
    """Extract classes from a JAR (transparently handling Mojang bundler JARs)."""
    result: Dict[str, ExtractedClass] = {}
    with zipfile.ZipFile(jar_path, "r") as zf:
        names = zf.namelist()
        # Mojang 1.18+ server bundler wraps the real server jar inside META-INF/versions/
        nested_server = [
            n for n in names if n.startswith("META-INF/versions/") and n.endswith(".jar")
        ]
        if nested_server and not any(n.endswith(".class") for n in names if "/" not in n or n.startswith("net/")):
            inner_bytes = zf.read(nested_server[0])
            with zipfile.ZipFile(io.BytesIO(inner_bytes), "r") as inner_zf:
                _read_zip_classes(inner_zf, mapper, allowed_prefixes, jar_path.name, result, client_only_out)
        else:
            _read_zip_classes(zf, mapper, allowed_prefixes, jar_path.name, result, client_only_out)
    return result


def _peek_class_hierarchy(data: bytes) -> Optional[Tuple[str, str, List[str]]]:
    """Fast header-only parse returning `(obf_this, obf_super, obf_ifaces)` for ProGuard inheritance remapping."""
    if len(data) < 24 or struct.unpack_from(">I", data, 0)[0] != 0xCAFEBABE:
        return None
    pos = 8
    cp_count = struct.unpack_from(">H", data, pos)[0]
    pos += 2
    utf8s: Dict[int, str] = {}
    cls_refs: Dict[int, int] = {}
    i = 1
    while i < cp_count:
        tag = data[pos]
        pos += 1
        if tag == 1:
            length = struct.unpack_from(">H", data, pos)[0]
            pos += 2
            utf8s[i] = data[pos : pos + length].decode("utf-8", errors="replace")
            pos += length
        elif tag in (3, 4):
            pos += 4
        elif tag in (5, 6):
            pos += 8
            i += 2
            continue
        elif tag == 7:
            cls_refs[i] = struct.unpack_from(">H", data, pos)[0]
            pos += 2
        elif tag in (8, 16, 19, 20):
            pos += 2
        elif tag in (9, 10, 11, 12, 17, 18):
            pos += 4
        elif tag == 15:
            pos += 3
        else:
            return None
        i += 1
    if pos + 8 > len(data):
        return None
    _flags, this_idx, super_idx = struct.unpack_from(">HHH", data, pos)
    pos += 6
    iface_count = struct.unpack_from(">H", data, pos)[0]
    pos += 2
    if pos + 2 * iface_count > len(data):
        return None
    obf_this = utf8s.get(cls_refs.get(this_idx, 0), "")
    obf_super = utf8s.get(cls_refs.get(super_idx, 0), "") if super_idx else ""
    obf_ifaces = [
        utf8s.get(cls_refs.get(struct.unpack_from(">H", data, pos + 2 * k)[0], 0), "")
        for k in range(iface_count)
    ]
    if not obf_this:
        return None
    return obf_this, obf_super, [x for x in obf_ifaces if x]


def _read_zip_classes(
    zf: zipfile.ZipFile,
    mapper: Optional[ProguardMapper],
    allowed_prefixes: Optional[Tuple[str, ...]],
    source_name: str,
    out: Dict[str, ExtractedClass],
    client_only_out: Optional[Set[str]] = None,
) -> None:
    entries = [e for e in sorted(zf.namelist()) if e.endswith(".class") and not e.startswith("META-INF/")]
    raw_by_entry: List[Tuple[str, bytes]] = [(entry, zf.read(entry)) for entry in entries]
    if mapper is not None:
        # Pass 1: register obfuscated inheritance graph so inherited Vanilla calls
        # (e.g. SmoothSwimmingLookControl -> LookControl.rotateTowards) remap cleanly.
        for _entry, raw in raw_by_entry:
            hdr = _peek_class_hierarchy(raw)
            if hdr is not None:
                mapper.register_obf_hierarchy(hdr[0], hdr[1], hdr[2])
    for _entry, raw in raw_by_entry:
        parsed = parse_class_bytes(raw, mapper=mapper, source_jar=source_name)
        if parsed is None:
            continue
        if parsed.client_only:
            if client_only_out is not None:
                client_only_out.add(parsed.name)
            continue
        if allowed_prefixes and not parsed.name.startswith(allowed_prefixes):
            continue
        out[parsed.name] = parsed


def _is_subclass_of(
    cls_name: str,
    target: str,
    hierarchy: Dict[str, ExtractedClass],
) -> bool:
    cur: Optional[str] = cls_name
    visited: Set[str] = set()
    while cur and cur not in visited:
        if cur == target:
            return True
        visited.add(cur)
        info = hierarchy.get(cur)
        if info is None:
            break
        cur = info.super_class
    return False


def _implements_interface(
    cls_name: str,
    target_iface: str,
    hierarchy: Dict[str, ExtractedClass],
) -> bool:
    stack: List[str] = [cls_name]
    visited: Set[str] = set()
    while stack:
        cur = stack.pop()
        if cur in visited:
            continue
        visited.add(cur)
        if cur == target_iface:
            return True
        info = hierarchy.get(cur)
        if info is None:
            continue
        if info.super_class:
            stack.append(info.super_class)
        stack.extend(info.interfaces)
    return False


def _is_forbidden_auto_backing(name: str) -> bool:
    # Pure immutable data records living under `server/network/` that touch zero IO/sockets.
    if name == "net/minecraft/server/network/Filterable":
        return False
    return name in FORBIDDEN_AUTO_BACKING_EXACT or name.startswith(FORBIDDEN_AUTO_BACKING_PREFIXES)


def resolve_delegating_target(
    cls_name: str,
    hierarchy: Dict[str, ExtractedClass],
) -> Optional[str]:
    if cls_name in GENERATED_DELEGATING_TARGETS:
        return GENERATED_DELEGATING_TARGETS[cls_name]
    if _is_forbidden_auto_backing(cls_name):
        return None
    for ancestor, target in STRUCTURAL_DELEGATING_ANCESTORS:
        if _is_subclass_of(cls_name, ancestor, hierarchy):
            return target
    return None


def classify_backing(
    cls: ExtractedClass,
    core_classes: Set[str],
    hierarchy: Dict[str, ExtractedClass],
) -> str:
    """Assign fail-closed 4-tier backing classification."""
    name = cls.name
    if name in core_classes:
        return "backed_core"
    if name in GENERATED_DELEGATING_TARGETS:
        return "generated_delegating"
    if _is_forbidden_auto_backing(name):
        return "signature_only_unbacked"
    if name in GENERATED_PURE_CLASSES:
        return "generated_pure"
    # Every server-side enum is pure value data (constants + values() + valueOf())
    if cls.access_flags & ACC_ENUM:
        return "generated_pure"
    # Every NeoForge / Bus / FML annotation or marker interface
    if (cls.access_flags & ACC_ANNOTATION) and name.startswith("net/neoforged/"):
        return "generated_pure"
    # Every NeoForge / Bus event DTO subclass
    if name.startswith("net/neoforged/") and _is_subclass_of(
        name, "net/neoforged/bus/api/Event", hierarchy
    ):
        return "generated_pure"
    # NeoForge ModConfigSpec$ConfigValue typed value holders (BooleanValue, IntValue, ...)
    if _is_subclass_of(
        name, "net/neoforged/neoforge/common/ModConfigSpec$ConfigValue", hierarchy
    ):
        return "generated_pure"
    # Pure blockstate property / value-provider / recipe DTO subclasses
    if (
        _is_subclass_of(name, "net/minecraft/world/level/block/state/properties/Property", hierarchy)
        or _is_subclass_of(name, "net/minecraft/util/valueproviders/IntProvider", hierarchy)
        or _is_subclass_of(name, "net/minecraft/util/valueproviders/FloatProvider", hierarchy)
        or _is_subclass_of(name, "net/minecraft/world/level/levelgen/heightproviders/HeightProvider", hierarchy)
        or _implements_interface(name, "net/minecraft/world/item/crafting/Recipe", hierarchy)
        or _implements_interface(name, "net/minecraft/world/item/crafting/RecipeInput", hierarchy)
        or _implements_interface(name, "net/minecraft/world/item/crafting/RecipeSerializer", hierarchy)
        or _implements_interface(name, "net/minecraft/world/item/crafting/RecipeType", hierarchy)
    ):
        return "generated_pure"
    # Pure Java 21 records whose components are primitives/Strings/known pure types
    if cls.super_class == "java/lang/Record" and cls.record_components:
        if all(_is_pure_value_descriptor(desc, core_classes, hierarchy) for _, desc in cls.record_components):
            return "generated_pure"
    # Pure tag / registry constant-holder classes (no mutable state)
    if (
        name.startswith("net/minecraft/tags/")
        and name.endswith("Tags")
        and (cls.access_flags & (ACC_INTERFACE | ACC_ABSTRACT)) == 0
    ):
        return "generated_pure"
    # Structural delegation: direct subclasses of backed core boundaries
    if resolve_delegating_target(name, hierarchy) is not None:
        return "generated_delegating"
    return "signature_only_unbacked"


def _is_pure_value_descriptor(
    desc: str,
    core_classes: Optional[Set[str]] = None,
    hierarchy: Optional[Dict[str, ExtractedClass]] = None,
) -> bool:
    if desc in ("Z", "B", "C", "S", "I", "J", "F", "D"):
        return True
    if desc in (
        "Ljava/lang/String;",
        "Ljava/util/List;",
        "Ljava/util/Set;",
        "Ljava/util/Map;",
        "Ljava/util/Optional;",
        "Lnet/minecraft/resources/ResourceLocation;",
        "Lnet/minecraft/resources/ResourceKey;",
        "Lnet/minecraft/core/BlockPos;",
        "Lnet/minecraft/core/Holder;",
        "Lnet/minecraft/world/phys/Vec3;",
        "Lnet/minecraft/world/level/ChunkPos;",
        "Lnet/minecraft/network/chat/Component;",
        "Lnet/minecraft/tags/TagKey;",
        "Lnet/minecraft/world/item/ItemStack;",
        "Lnet/minecraft/world/level/block/state/BlockState;",
        "Lnet/minecraft/nbt/CompoundTag;",
    ):
        return True
    if desc.startswith("L") and desc.endswith(";"):
        internal = desc[1:-1]
        if internal in GENERATED_PURE_CLASSES or internal in GENERATED_DELEGATING_TARGETS:
            return True
        if core_classes is not None and internal in core_classes:
            return True
        if internal in (
            "net/minecraft/util/random/Weight",
            "net/minecraft/core/HolderSet",
            "net/neoforged/neoforge/fluids/FluidStack",
        ):
            return True
        if hierarchy is not None:
            info = hierarchy.get(internal)
            if info is not None and (info.access_flags & ACC_ENUM):
                return True
    return False


def parse_java_source_hierarchy(java_root: Path) -> Dict[str, Tuple[Optional[str], List[str]]]:
    """Extract clean-room `super`/`interfaces` from hand-written `compat/*/java/` sources."""
    out: Dict[str, Tuple[Optional[str], List[str]]] = {}
    if not java_root.is_dir():
        return out
    pkg_re = re.compile(r"^\s*package\s+([\w.]+)\s*;", re.MULTILINE)
    imp_re = re.compile(r"^\s*import\s+([\w.$]+)\s*;", re.MULTILINE)
    decl_re = re.compile(
        r"\b(class|interface|enum|record)\s+([A-Za-z_]\w*)\s*(?:<[^>{]*>)?\s*(?:\([^)]*\)\s*)?"
        r"(?:extends\s+([^{]+?))?(?:implements\s+([^{]+?))?\s*\{"
    )
    for java_file in sorted(java_root.rglob("*.java")):
        text = java_file.read_text(encoding="utf-8", errors="replace")
        pkg_m = pkg_re.search(text)
        pkg = pkg_m.group(1).replace(".", "/") if pkg_m else ""
        imports: Dict[str, str] = {}
        for im in imp_re.finditer(text):
            fqn = im.group(1).replace(".", "/")
            simple = fqn.rsplit("/", 1)[-1]
            imports[simple] = fqn
        m = decl_re.search(text)
        if not m:
            continue
        kind, simple_name, ext_raw, imp_raw = m.groups()
        internal = f"{pkg}/{simple_name}" if pkg else simple_name

        def resolve(raw_type: str) -> str:
            t = re.sub(r"<.*>", "", raw_type).strip()
            if "." in t:
                return t.replace(".", "/")
            if t in imports:
                return imports[t]
            if t in ("Object", "Enum", "Record", "Comparable", "CharSequence", "Iterable", "AutoCloseable", "Runnable"):
                return f"java/lang/{t}"
            if t == "Serializable":
                return "java/io/Serializable"
            return f"{pkg}/{t}" if pkg else t

        super_cls: Optional[str] = None
        ifaces: List[str] = []
        if kind == "enum":
            super_cls = "java/lang/Enum"
        elif kind == "record":
            super_cls = "java/lang/Record"
        elif kind == "interface":
            super_cls = "java/lang/Object"
            if ext_raw:
                ifaces.extend(resolve(part) for part in ext_raw.split(",") if part.strip())
        else:
            super_cls = resolve(ext_raw.split(",")[0]) if ext_raw else "java/lang/Object"
        if imp_raw:
            ifaces.extend(resolve(part) for part in imp_raw.split(",") if part.strip())
        out[internal] = (super_cls, sorted(set(ifaces)))
    return out


def discover_runtime_stdlib_jars(extra_jars: Sequence[Path] = ()) -> List[Path]:
    """Discover MC 1.21.1 pure-Java runtime stdlib JARs (gson, guava, fastutil, joml, etc.)."""
    found: Dict[str, Path] = {}
    for p in extra_jars:
        if p.is_file():
            found[p.name] = p

    search_roots: List[Path] = []
    env_dir = os.environ.get("MEGU_MC_LIBRARIES_DIR")
    if env_dir:
        search_roots.append(Path(env_dir))
    search_roots.extend(
        [
            Path.home() / ".minecraft" / "libraries",
            Path.home() / ".local" / "share" / "PrismLauncher" / "libraries",
        ]
    )

    for group_rel, artifact, preferred_ver in MC_1211_STDLIB_SPECS:
        if any(name.startswith(f"{artifact}-") for name in found):
            continue
        chosen: Optional[Path] = None
        # Pass 1: exact pinned MC 1.21.1 version
        for root in search_roots:
            exact = root / group_rel / artifact / preferred_ver / f"{artifact}-{preferred_ver}.jar"
            if exact.is_file():
                chosen = exact
                break
        # Pass 2: deterministic fallback to highest matching version under artifact dir
        if chosen is None:
            candidates: List[Path] = []
            for root in search_roots:
                art_dir = root / group_rel / artifact
                if art_dir.is_dir():
                    for jar in sorted(art_dir.rglob(f"{artifact}-*.jar")):
                        if any(
                            jar.name.endswith(s)
                            for s in ("-sources.jar", "-javadoc.jar", "-natives.jar")
                        ):
                            continue
                        candidates.append(jar)
            if candidates:
                chosen = sorted(candidates, key=lambda p: p.name)[-1]
        if chosen is not None:
            found[chosen.name] = chosen

    # Also auto-detect `kotlin-stdlib` nested inside a local KotlinForForge JAR when not in Maven libraries.
    if not any(name.startswith("kotlin-stdlib-") for name in found):
        kff_roots = [
            Path.home() / ".local" / "share" / "PrismLauncher" / "instances",
            Path.home() / ".minecraft" / "mods",
        ]
        for root in kff_roots:
            if not root.is_dir():
                continue
            kff_jars = sorted(root.rglob("kotlinforforge-*.jar"))
            if kff_jars:
                found[kff_jars[-1].name] = kff_jars[-1]
                break

    return [found[k] for k in sorted(found.keys())]


def _strip_array_owner(raw: str) -> Optional[str]:
    """Strip array dimensions (`[[LFoo;` -> `Foo`); return `None` for primitive arrays (`[I`)."""
    s = raw
    while s.startswith("["):
        s = s[1:]
    if not s:
        return None
    if len(s) == 1 and s in "ZBCSIJFDV":
        return None
    if s.startswith("L") and s.endswith(";"):
        return s[1:-1]
    return s


def _is_client_only_owner(owner: str, client_only_classes: Set[str]) -> bool:
    if owner.startswith("net/neoforged/neoforge/client/model/data/"):
        return False
    if owner.startswith("net/neoforged/neoforge/client/model/generators/"):
        return True
    return (
        owner in client_only_classes
        or owner.startswith("net/minecraft/client/")
        or owner.startswith("com/mojang/blaze3d/")
        or owner.startswith("net/minecraft/data/")
        or owner.startswith("net/neoforged/neoforge/data/event/")
        or owner.startswith("net/neoforged/neoforge/common/data/")
        or "/client/" in owner
    )


def _is_hard_forbidden_owner(owner: str) -> bool:
    if owner in SAFE_PURE_IN_MEMORY_IO_CLASSES:
        return False
    if owner in SAFE_CONCURRENT_CLASSES:
        return False
    if owner in SAFE_PURE_NIO_EXACT:
        return False
    if owner in SAFE_NETTY_BUF_CLASSES:
        return False
    if owner in SAFE_JUL_CLASSES:
        return False
    if owner in (
        "java/lang/reflect/Array",
        "java/lang/reflect/Modifier",
        "java/lang/reflect/Type",
        "java/awt/Color",
        "java/lang/Thread",
        "java/lang/Runtime",
        "java/nio/file/Path",
        "java/nio/file/Paths",
        "java/net/URI",
        "java/net/URISyntaxException",
        "org/objectweb/asm/Type",
        "java/util/ResourceBundle",
        "java/util/ServiceLoader$Provider",
    ):
        return False
    if owner in FORBIDDEN_JDK_EXACT:
        return True
    if owner.startswith("java/util/concurrent/"):
        return True
    if owner.startswith(FORBIDDEN_JDK_PREFIXES):
        return True
    return False


def _is_safe_jdk_owner(owner: str) -> bool:
    if _is_hard_forbidden_owner(owner):
        return False
    if owner in SAFE_PURE_IN_MEMORY_IO_CLASSES:
        return True
    if owner in SAFE_CONCURRENT_CLASSES:
        return True
    if owner in SAFE_PURE_NIO_EXACT:
        return True
    if owner in SAFE_NETTY_BUF_CLASSES:
        return True
    if owner in SAFE_JUL_CLASSES:
        return True
    if owner in (
        "java/lang/reflect/Array",
        "java/lang/reflect/Modifier",
        "java/lang/reflect/Type",
        "java/awt/Color",
        "java/lang/Thread",
        "java/lang/Runtime",
        "java/nio/file/Path",
        "java/nio/file/Paths",
        "java/net/URI",
        "java/net/URISyntaxException",
        "org/objectweb/asm/Type",
        "java/util/ResourceBundle",
        "java/util/ServiceLoader$Provider",
    ):
        return True
    return owner.startswith(SAFE_PURE_JDK_PREFIXES)


SAFE_REFLECT_MODIFIER_METHODS: Set[str] = {
    "isPublic", "isPrivate", "isProtected", "isStatic", "isFinal",
    "isSynchronized", "isVolatile", "isTransient", "isNative",
    "isInterface", "isAbstract", "isStrict",
}


def _is_safe_external_method_call(owner: str, mname: str) -> bool:
    if owner == "java/lang/System":
        return mname in SAFE_SYSTEM_METHODS
    if owner == "java/lang/Runtime":
        return mname in SAFE_RUNTIME_READONLY_METHODS
    if owner in ("java/nio/file/Path", "java/nio/file/Paths"):
        return mname in SAFE_PURE_PATH_METHODS
    if owner == "java/net/URI":
        return mname in SAFE_PURE_URI_METHODS
    if owner == "org/objectweb/asm/Type":
        return mname in SAFE_ASM_TYPE_METHODS
    if owner == "java/util/ResourceBundle":
        return mname in SAFE_RESOURCE_BUNDLE_METHODS
    if owner == "java/util/ServiceLoader$Provider":
        return mname in ("type", "get")
    if owner == "java/lang/Class":
        return mname in SAFE_CLASS_METHODS
    if owner == "java/lang/Thread":
        return mname in SAFE_THREAD_READONLY_METHODS
    if owner == "java/awt/Color":
        return mname in SAFE_AWT_COLOR_METHODS
    if owner in (
        "java/util/concurrent/CompletableFuture",
        "java/util/concurrent/Future",
        "java/util/concurrent/CompletionStage",
    ):
        return mname in SAFE_COMPLETABLE_FUTURE_SYNC_METHODS
    if owner == "java/lang/reflect/Array":
        return mname in SAFE_REFLECT_ARRAY_METHODS
    if owner == "java/lang/reflect/Modifier":
        return mname in SAFE_REFLECT_MODIFIER_METHODS
    if owner == "java/lang/reflect/Type":
        return mname == "getTypeName"
    if owner == "java/util/Properties":
        return mname in SAFE_PROPERTIES_IN_MEMORY_METHODS
    if owner == "java/util/logging/Logger":
        return mname in SAFE_JUL_LOGGER_METHODS
    if owner == "java/lang/Object" and mname in ("wait", "notify", "notifyAll", "finalize"):
        return False
    return _is_safe_jdk_owner(owner)


def _is_safe_external_field(owner: str, fname: str) -> bool:
    if owner == "java/lang/System":
        return fname in ("out", "err")
    if owner == "java/awt/Color":
        return fname in SAFE_AWT_COLOR_FIELDS
    if owner in (
        "java/lang/Thread",
        "java/lang/Runtime",
        "java/nio/file/Path",
        "java/nio/file/Paths",
        "java/net/URI",
        "java/util/ResourceBundle",
    ):
        return False
    if owner == "org/objectweb/asm/Type":
        return fname in (
            "VOID_TYPE", "BOOLEAN_TYPE", "CHAR_TYPE", "BYTE_TYPE", "SHORT_TYPE",
            "INT_TYPE", "FLOAT_TYPE", "LONG_TYPE", "DOUBLE_TYPE",
            "VOID", "BOOLEAN", "CHAR", "BYTE", "SHORT", "INT", "FLOAT", "LONG",
            "DOUBLE", "ARRAY", "OBJECT", "METHOD",
        )
    return _is_safe_jdk_owner(owner)


def compute_bytecode_verified_closure(
    extracted: Dict[str, ExtractedClass],
    initial_backing: Dict[str, str],
    client_only_classes: Set[str],
) -> Tuple[Dict[str, List[str]], Dict[str, int]]:
    """Co-inductive method-level bytecode safety closure (greatest fixed point).

    Returns:
      - `verified_methods_by_class`: `{cls_name: sorted safe public/protected methods}`
        for candidate classes promoted to `bytecode_verified_pure`
      - `excluded_tainted_counts`: `{cls_name: count of excluded tainted public/protected methods}`

    Every method in `extracted` (including private/package-private/synthetic helpers
    and `<clinit>()V`) is inspected. Direct taints (native, disallowed opcodes,
    unsafe invokedynamic, reflection/IO/net/threads/Unsafe/unknown classes, forbidden
    auto-backing namespaces, or missing `Code` on non-abstract methods) propagate
    backwards along the resolved call graph + static-initializer dependencies to
    fixed point.
    """
    anchored_safe: Set[str] = {
        cname
        for cname, bk in initial_backing.items()
        if bk in ("backed_core", "generated_pure", "generated_delegating")
    }

    # Build downward subtype index for resolving abstract/interface dispatches
    subtypes: Dict[str, List[str]] = {}
    for cname, ext in extracted.items():
        if ext.super_class and ext.super_class in extracted:
            subtypes.setdefault(ext.super_class, []).append(cname)
        for ifc in ext.interfaces:
            if ifc in extracted:
                subtypes.setdefault(ifc, []).append(cname)

    # Memoized upward method declaration lookup in `extracted`
    resolve_cache: Dict[Tuple[str, str], Optional[Tuple[str, ExtractedMethodFacts]]] = {}

    def resolve_method_up(owner: str, sig: str) -> Optional[Tuple[str, ExtractedMethodFacts]]:
        key = (owner, sig)
        if key in resolve_cache:
            return resolve_cache[key]
        visited: Set[str] = set()
        q: deque[str] = deque([owner])
        found: Optional[Tuple[str, ExtractedMethodFacts]] = None
        while q:
            cur = q.popleft()
            if cur in visited:
                continue
            visited.add(cur)
            ext = extracted.get(cur)
            if ext is None:
                continue
            mf = ext.method_facts.get(sig)
            if mf is not None:
                found = (cur, mf)
                break
            if ext.super_class:
                q.append(ext.super_class)
            for ifc in ext.interfaces:
                q.append(ifc)
        resolve_cache[key] = found
        return found

    # Memoized downward concrete implementors for an abstract/interface method
    impls_cache: Dict[Tuple[str, str], List[Tuple[str, str]]] = {}

    def concrete_implementors(owner: str, sig: str) -> List[Tuple[str, str]]:
        key = (owner, sig)
        if key in impls_cache:
            return impls_cache[key]
        visited: Set[str] = set()
        q: deque[str] = deque(subtypes.get(owner, ()))
        result: List[Tuple[str, str]] = []
        while q:
            cur = q.popleft()
            if cur in visited:
                continue
            visited.add(cur)
            ext = extracted.get(cur)
            if ext is None:
                continue
            mf = ext.method_facts.get(sig)
            if mf is not None and not mf.is_abstract:
                result.append((cur, sig))
            for sub in subtypes.get(cur, ()):
                q.append(sub)
        impls_cache[key] = result
        return result

    # Step 1: Collect candidate method nodes & reverse dependency graph
    # Node key: `(class_name, method_sig)`
    rev_deps: Dict[Tuple[str, str], Set[Tuple[str, str]]] = {}
    tainted: Set[Tuple[str, str]] = set()
    abstract_nodes: List[Tuple[str, str]] = []
    tainted_classes_forbidden: Set[str] = {
        cname
        for cname in extracted
        if cname not in anchored_safe and _is_forbidden_auto_backing(cname)
    }

    def add_dep(caller: Tuple[str, str], callee: Tuple[str, str]) -> None:
        if caller != callee:
            rev_deps.setdefault(callee, set()).add(caller)

    for cname, ext in extracted.items():
        if cname in anchored_safe:
            continue
        is_forb_cls = cname in tainted_classes_forbidden
        has_clinit = "<clinit>()V" in ext.method_facts

        for sig, mf in ext.method_facts.items():
            node = (cname, sig)
            if is_forb_cls:
                tainted.add(node)
                continue
            # If the class has a `<clinit>()V`, every other method on `cname`
            # depends on `<clinit>()V` being safe (JVMS §5.5 class init).
            if has_clinit and sig != "<clinit>()V":
                add_dep(node, (cname, "<clinit>()V"))

            if mf.is_native or mf.bad_opcodes or mf.invokedynamic_unsafe:
                tainted.add(node)
                continue
            if mf.is_abstract:
                # Defer abstract/interface dispatch wiring until concrete `<clinit>`
                # taints are known so uninstantiable forbidden subclasses (e.g.
                # `commons-lang3/builder/Diff extends Pair`) cannot poison pure APIs.
                abstract_nodes.append(node)
                continue
            if not mf.has_code:
                # Non-abstract, non-native method without `Code` attribute (stub): fail closed!
                tainted.add(node)
                continue

            # Check referenced owners (new, checkcast, instanceof, catch_type, ldc <Class>, fields, invokes)
            direct_bad = False
            for raw_owner in mf.referenced_owners:
                base = _strip_array_owner(raw_owner)
                if base is None:
                    continue
                if _is_client_only_owner(base, client_only_classes):
                    continue
                if base in anchored_safe:
                    continue
                if base == "net/minecraft/Util":
                    # Only pure static helper intrinsics (`SAFE_UTIL_PURE_METHODS` / `NIL_UUID`)
                    # are permitted; exact member checks below fail closed on IO/threadpool calls.
                    continue
                if base == "net/neoforged/neoforge/data/loading/DatagenModLoader":
                    # Only deterministic `isRunningDataGen()Z` intrinsic is permitted; exact
                    # member checks below fail closed on IO/data-gen launcher calls.
                    continue
                if base in (
                    "org/apache/commons/lang3/StringEscapeUtils",
                    "org/apache/commons/lang3/Validate",
                    "org/apache/commons/lang3/ArrayUtils",
                    "org/joml/Math",
                    "com/google/common/cache/CacheBuilder",
                    "com/google/common/cache/Cache",
                    "com/google/common/cache/LoadingCache",
                    "com/google/common/cache/CacheLoader",
                    "com/google/gson/GsonBuilder",
                    "com/google/gson/Gson",
                    "com/google/gson/JsonParser",
                    "com/google/common/collect/HashBiMap",
                    "com/google/common/collect/BiMap",
                    "com/google/common/collect/ImmutableBiMap",
                    "oshi/util/tuples/Pair",
                    "oshi/util/tuples/Triplet",
                    "oshi/util/tuples/Quartet",
                    "oshi/util/tuples/Quintet",
                    "joptsimple/internal/Strings",
                    "java/util/ServiceLoader",
                    "java/util/ServiceLoader$Provider",
                    "com/google/common/util/concurrent/AtomicDouble",
                    "net/minecraft/network/Connection",
                    "java/util/ResourceBundle",
                    "java/net/URI",
                    "org/objectweb/asm/Type",
                ):
                    # Exact pure Rust-backed intrinsics avoid loading tainted `<clinit>`
                    # (`ArrayUtils` / `org/joml/Options` / Guava `sun.misc.Unsafe` / Gson reflection).
                    continue
                if _is_hard_forbidden_owner(base):
                    direct_bad = True
                    break
                if base in extracted:
                    if base in tainted_classes_forbidden:
                        direct_bad = True
                        break
                    # Touching class `base` triggers `base.<clinit>()V` if present
                    if "<clinit>()V" in extracted[base].method_facts:
                        add_dep(node, (base, "<clinit>()V"))
                    continue
                if _is_safe_jdk_owner(base):
                    continue
                # Unknown external class outside universe + pure JDK -> fail closed!
                direct_bad = True
                break
            if direct_bad:
                tainted.add(node)
                continue

            # Check field accesses on external owners (e.g. System.in) & Util
            for raw_owner, fname, _fdesc in mf.referenced_fields:
                base = _strip_array_owner(raw_owner)
                if base is None or base in anchored_safe:
                    continue
                if base == "net/minecraft/Util":
                    if fname not in ("NIL_UUID", "timeSource"):
                        direct_bad = True
                        break
                    continue
                if base == "net/neoforged/neoforge/data/loading/DatagenModLoader":
                    direct_bad = True
                    break
                if base in extracted:
                    continue
                if _is_client_only_owner(base, client_only_classes):
                    continue
                if not _is_safe_external_field(base, fname):
                    direct_bad = True
                    break
            if direct_bad:
                tainted.add(node)
                continue

            # Check method calls & wire call-graph edges
            for raw_owner, mname, mdesc in mf.called_methods:
                # Array methods (`[T.clone()`) are handled by universal array clone
                if raw_owner.startswith("["):
                    if mname not in ("clone", "equals", "hashCode", "toString", "getClass"):
                        direct_bad = True
                        break
                    continue
                if _is_client_only_owner(raw_owner, client_only_classes):
                    continue
                if raw_owner in anchored_safe:
                    continue
                if raw_owner == "net/minecraft/Util":
                    if mname not in SAFE_UTIL_PURE_METHODS:
                        direct_bad = True
                        break
                    continue
                if raw_owner == "net/neoforged/neoforge/data/loading/DatagenModLoader":
                    if not (mname == "isRunningDataGen" and mdesc == "()Z"):
                        direct_bad = True
                        break
                    continue
                if raw_owner == "net/minecraft/network/Connection":
                    if mname not in SAFE_CONNECTION_PURE_METHODS:
                        direct_bad = True
                        break
                    continue
                if _is_rust_backed_stdlib_method(raw_owner, mname):
                    continue
                if raw_owner in extracted:
                    if raw_owner in tainted_classes_forbidden:
                        direct_bad = True
                        break
                    callee_sig = f"{mname}{mdesc}"
                    resolved = resolve_method_up(raw_owner, callee_sig)
                    if resolved is not None:
                        decl_owner, _decl_mf = resolved
                        if decl_owner not in anchored_safe and not _is_rust_backed_stdlib_method(decl_owner, mname):
                            add_dep(node, (decl_owner, callee_sig))
                    else:
                        # Inherited from external superclass/interface anywhere up the hierarchy
                        # (e.g. ImmutableMultiset -> ImmutableCollection -> AbstractCollection -> Collection)
                        if mname in ("equals", "hashCode", "toString", "getClass", "<init>"):
                            continue
                        inherited_safe = False
                        anc_vis: Set[str] = set()
                        anc_q: deque[str] = deque([raw_owner])
                        while anc_q:
                            cur = anc_q.popleft()
                            if cur in anc_vis:
                                continue
                            anc_vis.add(cur)
                            cext = extracted.get(cur)
                            if cext is None:
                                if _is_safe_external_method_call(cur, mname):
                                    inherited_safe = True
                                    break
                                continue
                            if cext.super_class:
                                anc_q.append(cext.super_class)
                            for ifc in cext.interfaces:
                                anc_q.append(ifc)
                        if inherited_safe:
                            continue
                        direct_bad = True
                        break
                    continue
                if not _is_safe_external_method_call(raw_owner, mname):
                    direct_bad = True
                    break
            if direct_bad:
                tainted.add(node)

    # Step 2a: Reverse BFS fixed-point taint propagation over concrete call graph
    def propagate_taints(seeds: Iterable[Tuple[str, str]]) -> None:
        queue: deque[Tuple[str, str]] = deque(seeds)
        while queue:
            bad_node = queue.popleft()
            for caller in rev_deps.get(bad_node, ()):
                if caller not in tainted:
                    tainted.add(caller)
                    queue.append(caller)

    propagate_taints(list(tainted))

    # Step 2b: Liskov-Substitutability Closed-World Interface/Virtual Verification.
    # For any concrete class `B` whose override `B.m` of an inherited abstract/interface
    # method `I.m` is TAINTED, `B` is NOT a valid Tier-2 implementor of `I`: instead of
    # letting one unrelated tainted subclass (e.g. `JsonOps` or a networking `StreamCodec`)
    # poison `I.m` and every pure caller, we TAINT `B`'s constructors (`B.<init>(*)`) and
    # propagate so `B` can NEVER be instantiated in Tier-2. Every remaining instantiable
    # implementor of `I.m` is guaranteed bytecode-verified pure; if `I.m` has concrete
    # implementors in the universe and ZERO safe/anchored implementors survive, `I.m`
    # itself fails closed and is tainted.
    while True:
        new_seeds: List[Tuple[str, str]] = []
        for abs_node in abstract_nodes:
            if abs_node in tainted:
                continue
            cname, sig = abs_node
            impls = concrete_implementors(cname, sig)
            if not impls:
                continue
            safe_impl_found = False
            tainted_instantiable_impls: List[Tuple[str, List[str]]] = []
            for impl_node in impls:
                impl_cls = impl_node[0]
                if impl_cls in anchored_safe:
                    safe_impl_found = True
                    continue
                if impl_cls in tainted_classes_forbidden or (impl_cls, "<clinit>()V") in tainted:
                    continue
                impl_ext = extracted.get(impl_cls)
                if impl_ext is None:
                    continue
                if (
                    (impl_ext.super_class and _is_hard_forbidden_owner(impl_ext.super_class))
                    or any(_is_hard_forbidden_owner(ifc) for ifc in impl_ext.interfaces)
                ):
                    continue
                ctors = [s for s in impl_ext.method_facts if s.startswith("<init>(")]
                if ctors and all((impl_cls, c_sig) in tainted for c_sig in ctors):
                    continue
                if impl_node in tainted:
                    tainted_instantiable_impls.append((impl_cls, ctors))
                else:
                    safe_impl_found = True
            if not safe_impl_found:
                # Case 1: ZERO safe implementors exist (e.g. `Vector3fc.get(ByteBuffer)` or
                # IO-only interface method) -> taint `I.m` directly so no Tier-2 code can
                # invoke `I.m`, without unnecessarily poisoning `Vector3f.<init>()`!
                tainted.add(abs_node)
                new_seeds.append(abs_node)
            elif tainted_instantiable_impls:
                # Case 3 (mixed): `I.m` remains callable in Tier-2 because safe implementors
                # exist -> taint constructors of each non-substitutable tainted implementor `B`
                # so no Tier-2 code can instantiate `B` and dispatch `I.m` to `B.m`.
                for impl_cls, ctors in tainted_instantiable_impls:
                    for c_sig in ctors:
                        c_node = (impl_cls, c_sig)
                        if c_node not in tainted:
                            tainted.add(c_node)
                            new_seeds.append(c_node)
                    impl_ext = extracted.get(impl_cls)
                    if not ctors and impl_ext is not None and "<clinit>()V" in impl_ext.method_facts:
                        cl_node = (impl_cls, "<clinit>()V")
                        if cl_node not in tainted:
                            tainted.add(cl_node)
                            new_seeds.append(cl_node)
        if not new_seeds:
            break
        propagate_taints(new_seeds)

    # Step 3: Collect verified classes & ONLY their untainted public/protected methods
    verified_methods_by_class: Dict[str, List[str]] = {}
    excluded_tainted_counts: Dict[str, int] = {}

    for cname, ext in extracted.items():
        if cname in anchored_safe or cname in tainted_classes_forbidden:
            continue
        # If `<clinit>()V` is tainted, the entire class fails closed (JVMS §5.5)!
        if (cname, "<clinit>()V") in tainted:
            continue
        # Superclass & interfaces must not be hard-forbidden
        if ext.super_class and _is_hard_forbidden_owner(ext.super_class):
            continue
        if any(_is_hard_forbidden_owner(ifc) for ifc in ext.interfaces):
            continue

        safe_pub: List[str] = []
        tainted_pub = 0
        for sig in ext.methods:
            if (cname, sig) in tainted:
                tainted_pub += 1
            elif sig in ext.method_facts:
                safe_pub.append(sig)

        # Do not promote a class whose only surviving method is a trivial 0-arg `<init>()V`
        # while all its real methods were tainted (parameterized pure value constructors like
        # `TreeGrower.<init>(String, Optional, ...)` remain exposed strictly at method level!).
        if tainted_pub > 0 and safe_pub == ["<init>()V"]:
            continue

        if safe_pub:
            verified_methods_by_class[cname] = sorted(set(safe_pub))
            if tainted_pub > 0:
                excluded_tainted_counts[cname] = tainted_pub
        elif (
            not ext.methods
            and tainted_pub == 0
            and (
                bool(ext.fields)
                or (ext.access_flags & (ACC_INTERFACE | ACC_ANNOTATION)) != 0
                or (
                    ext.super_class is not None
                    and ext.super_class != "java/lang/Object"
                    and ext.super_class in extracted
                    and (ext.super_class, "<clinit>()V") not in tainted
                )
            )
        ):
            # Pure static constant-holder class (e.g. NeoForgeDataMaps with verified-pure
            # `<clinit>()V` and zero public methods), pure marker interface/annotation,
            # or pure empty inheritance facade (e.g. Kotlin `@JvmMultifileClass` facades
            # like `StringsKt`/`CollectionsKt` delegating solely to verified superclasses).
            verified_methods_by_class[cname] = []

    # Also collect bytecode-verified pure helper methods on `backed_core` classes
    # (e.g. `BlockPos.above(I)`, `Vec3.normalize()`, `ChunkPos.getMinBlockX()`)
    # so the generated overlay exposes every provably pure Vanilla/NeoForge method
    # on core classes while still excluding any method touching IO/net/reflection.
    safe_verified_classes: Set[str] = anchored_safe | set(verified_methods_by_class.keys())
    for cname, ext in extracted.items():
        if initial_backing.get(cname) != "backed_core":
            continue
        safe_extra: List[str] = []
        for sig in ext.methods:
            mf = ext.method_facts.get(sig)
            if mf is None or mf.is_native or mf.bad_opcodes or mf.invokedynamic_unsafe:
                continue
            if not mf.is_abstract and not mf.has_code:
                continue
            ok = True
            for raw_owner in mf.referenced_owners:
                base = _strip_array_owner(raw_owner)
                if base is None or base in safe_verified_classes or _is_client_only_owner(base, client_only_classes):
                    continue
                if base in ("net/minecraft/Util", "net/neoforged/neoforge/data/loading/DatagenModLoader"):
                    continue
                if _is_hard_forbidden_owner(base) or base in tainted_classes_forbidden or not _is_safe_jdk_owner(base):
                    ok = False
                    break
            if not ok:
                continue
            for raw_owner, fname, _fdesc in mf.referenced_fields:
                base = _strip_array_owner(raw_owner)
                if base is None or base in safe_verified_classes or _is_client_only_owner(base, client_only_classes):
                    continue
                if base == "net/minecraft/Util":
                    if fname not in ("NIL_UUID", "timeSource"):
                        ok = False
                        break
                    continue
                if not _is_safe_external_field(base, fname):
                    ok = False
                    break
            if not ok:
                continue
            for raw_owner, mname, mdesc in mf.called_methods:
                if raw_owner.startswith("["):
                    if mname not in ("clone", "equals", "hashCode", "toString", "getClass"):
                        ok = False
                        break
                    continue
                if _is_client_only_owner(raw_owner, client_only_classes) or _is_rust_backed_stdlib_method(raw_owner, mname):
                    continue
                if raw_owner == "net/minecraft/Util":
                    if mname not in SAFE_UTIL_PURE_METHODS:
                        ok = False
                        break
                    continue
                if raw_owner == "net/neoforged/neoforge/data/loading/DatagenModLoader":
                    if not (mname == "isRunningDataGen" and mdesc == "()Z"):
                        ok = False
                        break
                    continue
                if raw_owner in safe_verified_classes:
                    csig = f"{mname}{mdesc}"
                    if raw_owner in verified_methods_by_class and (raw_owner, csig) in tainted:
                        ok = False
                        break
                    continue
                if not _is_safe_external_method_call(raw_owner, mname):
                    ok = False
                    break
            if ok:
                safe_extra.append(sig)
        if safe_extra:
            verified_methods_by_class[cname] = sorted(set(safe_extra))

    return verified_methods_by_class, excluded_tainted_counts


def discover_pinned_neoforge_jars() -> List[Path]:
    cache = NEOFORGE_DIR / ".cache"
    deps_file = NEOFORGE_DIR / "dependencies.json"
    if not deps_file.is_file():
        return []
    pins = json.loads(deps_file.read_text(encoding="utf-8"))
    jars: List[Path] = []
    for key in ("neoforge", "bus", "fml", "distmarker"):
        pin = pins.get(key)
        if not pin:
            continue
        jar_path = cache / pin["url"].rsplit("/", 1)[1]
        if jar_path.is_file():
            actual = sha256_file(jar_path)
            if actual != pin["sha256"]:
                raise RuntimeError(
                    f"Pinned SHA-256 mismatch for {jar_path.name}: expected {pin['sha256']}, got {actual}"
                )
            jars.append(jar_path)
    return jars


def auto_detect_vanilla_jar() -> Optional[Path]:
    env = os.environ.get("MEGU_VANILLA_JAR")
    if env and Path(env).is_file():
        return Path(env)
    for candidate in (
        Path.home() / "civitas-sewm-live" / "versions" / "1.21.1" / "server-1.21.1.jar",
        ROOT / "server-1.21.1.jar",
        ROOT / "server.jar",
    ):
        if candidate.is_file():
            return candidate
    return None


def auto_detect_mappings() -> Optional[Path]:
    env = os.environ.get("MEGU_VANILLA_MAPPINGS")
    if env and Path(env).is_file():
        return Path(env)
    for candidate in (
        Path("/data/jarprobe/server.txt"),
        ROOT / "server.txt",
    ):
        if candidate.is_file():
            return candidate
    return None


def auto_detect_neoforge_patched_mc_jar() -> Optional[Path]:
    """Locate local NeoForge-patched Minecraft 1.21.1 JAR containing NeoForge's injected Vanilla methods/fields.

    Only non-client (`!client_only`) `net/minecraft/*` classes are merged, giving
    Megu authoritative bytecode facts for NeoForge-patched Vanilla APIs (e.g.
    `PotionBrewing.getRecipes`, `TagBuilder.replace`, `ItemEntity.lifespan`,
    `Level.captureBlockSnapshots`, `Entity.getPersistentData`).
    """
    env = os.environ.get("MEGU_NEOFORGE_PATCHED_MC_JAR")
    if env and Path(env).is_file():
        return Path(env)
    search_roots = [
        Path.home() / ".local" / "share" / "PrismLauncher" / "libraries" / "net" / "neoforged" / "neoforge",
        Path.home() / ".minecraft" / "libraries" / "net" / "neoforged" / "neoforge",
    ]
    candidates: List[Path] = []
    for root in search_roots:
        if not root.is_dir():
            continue
        for vdir in sorted(root.glob("21.1.*")):
            for pat in (f"neoforge-{vdir.name}-server.jar", f"neoforge-{vdir.name}-client.jar"):
                p = vdir / pat
                if p.is_file():
                    candidates.append(p)
    if not candidates:
        return None
    # Prefer pinned 21.1.172 if present, otherwise deterministic highest 21.1.* version
    for p in candidates:
        if "21.1.172" in p.name:
            return p
    return sorted(candidates, key=lambda p: p.name)[-1]


def apply_neoforge_access_transformers(
    jar_path: Path,
    extracted: Dict[str, ExtractedClass],
) -> int:
    """Apply official NeoForge `META-INF/accesstransformer.cfg` visibility widenings.

    Mod code compiles against Vanilla classes after NeoForge applies its pinned
    access transformer (e.g. widening `WoodType.register` and
    `CriteriaTriggers.register` to `public`). Applying the exact pinned AT entries
    here exposes those already bytecode-verified methods without hand-maintained lists.
    """
    applied = 0
    with zipfile.ZipFile(jar_path, "r") as zf:
        if "META-INF/accesstransformer.cfg" not in zf.namelist():
            return 0
        raw = zf.read("META-INF/accesstransformer.cfg").decode("utf-8", errors="replace")

    for line in raw.splitlines():
        line = line.split("#", 1)[0].strip()
        if not line:
            continue
        parts = line.split()
        if len(parts) < 2:
            continue
        vis = parts[0].split("-")[0].split("+")[0]
        if vis not in ("public", "protected"):
            continue
        cls_name = parts[1].replace(".", "/")
        ext = extracted.get(cls_name)
        if ext is None:
            continue
        if len(parts) == 2:
            continue
        member = parts[2]
        if member == "*()":
            for sig, mf in ext.method_facts.items():
                if not mf.is_public_or_protected:
                    mf.is_public_or_protected = True
                    if sig not in ext.methods:
                        ext.methods.append(sig)
                    applied += 1
        elif "(" in member:
            mf = ext.method_facts.get(member)
            if mf is not None and not mf.is_public_or_protected:
                mf.is_public_or_protected = True
                if member not in ext.methods:
                    ext.methods.append(member)
                applied += 1
        elif member == "*":
            # NeoForge AT wildcard field widening (`public net.minecraft... *`)
            for fentry in list(ext.at_fields):
                if fentry not in ext.fields:
                    ext.fields.append(fentry)
                    applied += 1
        else:
            # Specific NeoForge AT field widening (`public net.minecraft... fieldName`)
            prefix = f"{member}:"
            for fentry in list(ext.at_fields):
                if fentry.startswith(prefix) and fentry not in ext.fields:
                    ext.fields.append(fentry)
                    applied += 1
    for ext in extracted.values():
        ext.methods.sort()
        ext.fields.sort()
    return applied


def build_full_surface(
    core_surface_path: Path,
    neoforge_jars: Sequence[Path],
    vanilla_jar: Optional[Path],
    mappings_path: Optional[Path],
    include_unbacked_members: bool = True,
    stdlib_jars: Sequence[Path] = (),
    neoforge_patched_mc_jar: Optional[Path] = None,
) -> Dict[str, object]:
    core_data = json.loads(core_surface_path.read_text(encoding="utf-8"))
    core_classes_raw: Dict[str, dict] = core_data.get("classes", {})
    core_names: Set[str] = set(core_classes_raw.keys())
    java_src_hier = parse_java_source_hierarchy(NEOFORGE_DIR / "java")

    extracted: Dict[str, ExtractedClass] = {}
    client_only_classes: Set[str] = set()
    provenance_inputs: Dict[str, object] = {
        "core_surface_sha256": sha256_file(core_surface_path),
        "generator_sha256": sha256_file(Path(__file__).resolve()),
    }

    def merge_extracted(new_classes: Dict[str, ExtractedClass]) -> None:
        for cname, cinfo in new_classes.items():
            if cname in extracted:
                merged = extracted[cname]
                merged.methods = sorted(set(merged.methods) | set(cinfo.methods))
                merged.fields = sorted(set(merged.fields) | set(cinfo.fields))
                merged.at_fields = sorted(set(merged.at_fields) | set(cinfo.at_fields))
                merged.interfaces = sorted(set(merged.interfaces) | set(cinfo.interfaces))
                merged.method_facts.update(cinfo.method_facts)
                if not merged.super_class and cinfo.super_class:
                    merged.super_class = cinfo.super_class
            else:
                extracted[cname] = cinfo

    # 1. Extract Vanilla 1.21.1 server JAR (remapped with Mojang server.txt)
    if vanilla_jar is not None:
        if mappings_path is None or not mappings_path.is_file():
            raise RuntimeError(
                "Vanilla JAR supplied without Mojang server.txt mappings (--mappings / MEGU_VANILLA_MAPPINGS)"
            )
        mapper = ProguardMapper(mappings_path)
        provenance_inputs["vanilla_jar"] = str(vanilla_jar)
        provenance_inputs["vanilla_jar_sha256"] = sha256_file(vanilla_jar)
        provenance_inputs["mappings"] = str(mappings_path)
        provenance_inputs["mappings_sha256"] = sha256_file(mappings_path)
        vanilla_classes = extract_jar_classes(
            vanilla_jar,
            mapper=mapper,
            allowed_prefixes=("net/minecraft/", "com/mojang/brigadier/", *RUNTIME_STDLIB_PREFIXES),
            client_only_out=client_only_classes,
        )
        extracted.update(vanilla_classes)

    # 1b. Merge NeoForge-patched non-client `net/minecraft/*` classes (adds NeoForge's
    #     injected Vanilla API methods/fields such as `PotionBrewing.getRecipes`,
    #     `TagBuilder.replace`, `ItemEntity.lifespan`, `Entity.getPersistentData`).
    if neoforge_patched_mc_jar is not None and neoforge_patched_mc_jar.is_file():
        provenance_inputs["neoforge_patched_mc_jar"] = str(neoforge_patched_mc_jar)
        provenance_inputs["neoforge_patched_mc_jar_sha256"] = sha256_file(neoforge_patched_mc_jar)
        patched_classes = extract_jar_classes(
            neoforge_patched_mc_jar,
            mapper=None,
            allowed_prefixes=("net/minecraft/",),
            client_only_out=client_only_classes,
        )
        merge_extracted(patched_classes)

    # 2. Extract pinned NeoForge / Bus / FML / DistMarker JARs
    nf_hashes: Dict[str, str] = {}
    at_widened = 0
    for jar_path in neoforge_jars:
        nf_hashes[jar_path.name] = sha256_file(jar_path)
        nf_classes = extract_jar_classes(
            jar_path,
            mapper=None,
            allowed_prefixes=("net/neoforged/", "net/minecraft/", "com/mojang/brigadier/"),
            client_only_out=client_only_classes,
        )
        merge_extracted(nf_classes)
        at_widened += apply_neoforge_access_transformers(jar_path, extracted)
    if nf_hashes:
        provenance_inputs["neoforge_jars_sha256"] = nf_hashes
    if at_widened:
        provenance_inputs["neoforge_accesstransformer_widened_methods"] = at_widened

    # 3. Extract MC 1.21.1 pure-Java runtime stdlib JARs (gson, guava, fastutil, joml, etc.)
    stdlib_hashes: Dict[str, str] = {}
    stdlib_allowed = ("com/mojang/brigadier/", *RUNTIME_STDLIB_PREFIXES)
    for jar_path in stdlib_jars:
        if not jar_path.is_file():
            continue
        stdlib_hashes[jar_path.name] = sha256_file(jar_path)
        if jar_path.name.startswith("kotlinforforge-"):
            with zipfile.ZipFile(jar_path, "r") as zf:
                for member in sorted(zf.namelist()):
                    base_name = member.rsplit("/", 1)[-1]
                    if member.startswith("META-INF/jarjar/") and base_name.startswith("kotlin-stdlib") and base_name.endswith(".jar"):
                        with zipfile.ZipFile(io.BytesIO(zf.read(member)), "r") as izf:
                            nested_out: Dict[str, ExtractedClass] = {}
                            _read_zip_classes(
                                izf,
                                mapper=None,
                                allowed_prefixes=("kotlin/",),
                                source_name=f"{jar_path.name}!{base_name}",
                                out=nested_out,
                                client_only_out=client_only_classes,
                            )
                            merge_extracted(nested_out)
            continue
        std_classes = extract_jar_classes(
            jar_path,
            mapper=None,
            allowed_prefixes=stdlib_allowed,
            client_only_out=client_only_classes,
        )
        merge_extracted(std_classes)
    if stdlib_hashes:
        provenance_inputs["runtime_stdlib_jars_sha256"] = stdlib_hashes

    # 4. Initial 4-tier structural backing pass, followed by co-inductive
    #    method-level bytecode verification closure (`bytecode_verified_pure`).
    all_names = sorted(set(core_names) | set(extracted.keys()))
    initial_backing: Dict[str, str] = {}
    for cname in all_names:
        ext = extracted.get(cname)
        if cname in core_names:
            initial_backing[cname] = "backed_core"
        elif ext is not None:
            initial_backing[cname] = classify_backing(ext, core_names, extracted)
        else:
            initial_backing[cname] = "signature_only_unbacked"

    verified_methods_by_class, excluded_tainted_counts = compute_bytecode_verified_closure(
        extracted, initial_backing, client_only_classes
    )

    # 5. Build output classes map with deterministic 5-tier backing
    #    (anonymous `$1`/`$2` helper classes participate in bytecode verification
    #    above so poisoned anonymous classes taint their callers, then are
    #    omitted from the exported public surface).
    out_classes: Dict[str, dict] = {}
    backing_counts = {
        "backed_core": 0,
        "generated_pure": 0,
        "bytecode_verified_pure": 0,
        "generated_delegating": 0,
        "signature_only_unbacked": 0,
    }

    for cname in all_names:
        ext = extracted.get(cname)
        if cname not in core_names and (
            re.search(r"\$\d+$", cname)
            or (ext is not None and (ext.access_flags & ACC_SYNTHETIC) != 0)
        ):
            continue
        core_entry = core_classes_raw.get(cname)
        backing = initial_backing[cname]
        if backing == "signature_only_unbacked" and cname in verified_methods_by_class:
            backing = "bytecode_verified_pure"

        # Determine super_class & interfaces
        super_cls: Optional[str] = None
        ifaces: Set[str] = set()
        if core_entry:
            if isinstance(core_entry.get("super"), str):
                super_cls = core_entry["super"]
            for ifc in core_entry.get("interfaces", []):
                if isinstance(ifc, str):
                    ifaces.add(ifc)
        if ext:
            if ext.super_class and (super_cls is None or super_cls == "java/lang/Object"):
                super_cls = ext.super_class
            ifaces.update(ext.interfaces)
        if cname in java_src_hier:
            j_sup, j_ifaces = java_src_hier[cname]
            if super_cls is None and j_sup:
                super_cls = j_sup
            ifaces.update(j_ifaces)

        # Methods & fields:
        # - `backed_core` preserves exact hand-written core surface AND merges
        #   Vanilla/NeoForge public fields whose type is not forbidden/client-only
        #   plus any co-inductively bytecode-verified pure helper methods.
        # - `bytecode_verified_pure` emits ONLY the co-inductively verified safe methods
        #   (tainted methods touching IO/reflection/native/Unsafe are strictly excluded!).
        if backing == "backed_core" and core_entry is not None:
            core_methods = set(core_entry.get("methods", []))
            if cname in verified_methods_by_class:
                core_methods.update(verified_methods_by_class[cname])
            methods = sorted(core_methods)
            core_fields = set(core_entry.get("fields", []))
            if ext is not None:
                for fentry in ext.fields:
                    if ":" not in fentry:
                        continue
                    _fn, fdesc = fentry.split(":", 1)
                    ft = _strip_array_owner(fdesc)
                    if ft is not None and (
                        _is_hard_forbidden_owner(ft)
                        or (_is_forbidden_auto_backing(ft) and ft not in GENERATED_DELEGATING_TARGETS)
                        or _is_client_only_owner(ft, client_only_classes)
                    ):
                        continue
                    core_fields.add(fentry)
            fields = sorted(core_fields)
        elif backing == "bytecode_verified_pure" and ext is not None:
            methods = verified_methods_by_class[cname]
            fields = ext.fields
        elif ext is not None and (backing != "signature_only_unbacked" or include_unbacked_members):
            if backing == "generated_pure" and ext.super_class == "java/lang/Record":
                ctors = [s for s in ext.method_facts if s.startswith("<init>(")]
                methods = sorted(set(ext.methods) | set(ctors))
            else:
                methods = ext.methods
            fields = ext.fields
        else:
            methods = []
            fields = []

        row: Dict[str, object] = {
            "backing": backing,
            "methods": methods,
            "fields": fields,
        }
        if ext is not None and backing != "signature_only_unbacked" and ext.at_fields:
            safe_at_fields: List[str] = []
            for fentry in ext.at_fields:
                if ":" not in fentry or fentry in fields:
                    continue
                _fn, fdesc = fentry.split(":", 1)
                ft = _strip_array_owner(fdesc)
                if ft is not None and (
                    _is_hard_forbidden_owner(ft)
                    or (_is_forbidden_auto_backing(ft) and ft not in GENERATED_DELEGATING_TARGETS)
                    or _is_client_only_owner(ft, client_only_classes)
                ):
                    continue
                safe_at_fields.append(fentry)
            if safe_at_fields:
                row["at_fields"] = sorted(set(safe_at_fields))
        if super_cls:
            row["super"] = super_cls
        if ifaces:
            row["interfaces"] = sorted(ifaces)
        if ext is not None:
            if ext.access_flags & ACC_ENUM:
                row["kind"] = "enum"
                if ext.enum_constants:
                    row["enum_constants"] = ext.enum_constants
            elif ext.access_flags & ACC_INTERFACE:
                row["kind"] = "interface"
            elif ext.access_flags & ACC_ANNOTATION:
                row["kind"] = "annotation"
            elif ext.super_class == "java/lang/Record":
                row["kind"] = "record"
                if ext.record_components:
                    row["record_components"] = [
                        {"name": n, "descriptor": d} for n, d in ext.record_components
                    ]
            if cname.startswith("net/neoforged/") and _is_subclass_of(
                cname, "net/neoforged/bus/api/Event", extracted
            ):
                row["cancellable"] = _implements_interface(
                    cname, "net/neoforged/bus/api/ICancellableEvent", extracted
                )
        if backing == "bytecode_verified_pure" and cname in excluded_tainted_counts:
            row["excluded_tainted_methods"] = excluded_tainted_counts[cname]
        delegate = resolve_delegating_target(cname, extracted)
        if backing == "generated_delegating" and delegate is not None:
            row["delegates_to"] = delegate

        out_classes[cname] = row
        backing_counts[backing] += 1

    return {
        "schema": "megu-neoforge-generated-v1",
        "schema_version": 2,
        "minecraft": core_data.get("minecraft", "1.21.1"),
        "neoforge": core_data.get("neoforge", "21.1.172"),
        "loader": core_data.get("loader", "neoforge"),
        "provenance": provenance_inputs,
        "counts": {
            "total_classes": len(out_classes),
            "client_only_classes": len(client_only_classes),
            **backing_counts,
        },
        "client_only_classes": sorted(client_only_classes),
        "classes": out_classes,
    }


def auto_detect_intermediary_jar() -> Optional[Path]:
    env = os.environ.get("MEGU_INTERMEDIARY_TINY")
    if env:
        p = Path(env)
        if p.is_file():
            return p
    home = Path.home()
    candidates = [
        home / ".local" / "share" / "PrismLauncher" / "libraries" / "net" / "fabricmc" / "intermediary" / "1.21.1" / "intermediary-1.21.1.jar",
        home / ".minecraft" / "libraries" / "net" / "fabricmc" / "intermediary" / "1.21.1" / "intermediary-1.21.1.jar",
    ]
    for p in candidates:
        if p.is_file():
            return p
    return None


class IntermediaryProjector:
    """Project Mojang/Yarn-named classes & members to Fabric Intermediary names.

    Supports both:
    - Tiny v1 / Tiny v2 `.tiny` mapping files (`official` / `named` -> `intermediary`)
    - Checked-in `compat/fabric-probe/runtime-intermediary.properties` fallback.
    """

    def __init__(self) -> None:
        self.class_map: Dict[str, str] = {}
        self.method_map: Dict[Tuple[str, str, str], str] = {}
        self.field_map: Dict[Tuple[str, str, str], str] = {}

    def load_properties(self, prop_path: Path) -> None:
        if not prop_path.is_file():
            return
        for raw in prop_path.read_text(encoding="utf-8", errors="replace").splitlines():
            line = raw.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            key, val = line.split("=", 1)
            key = key.replace("\\:", ":").strip()
            val = val.strip()
            if key.startswith("class."):
                self.class_map[key[len("class.") :]] = val
            elif key.startswith("field."):
                body = key[len("field.") :]
                if "." in body and ":" in body:
                    owner, rest = body.rsplit(".", 1)
                    fname, fdesc = rest.split(":", 1)
                    self.field_map[(owner, fname, fdesc)] = val
            elif key.startswith("method."):
                body = key[len("method.") :]
                if "." in body and "(" in body:
                    owner, rest = body.rsplit(".", 1)
                    open_p = rest.index("(")
                    mname, mdesc = rest[:open_p], rest[open_p:]
                    self.method_map[(owner, mname, mdesc)] = val

    def load_tiny(self, tiny_path: Path, proguard: Optional[ProguardMapper] = None) -> None:
        """Load Tiny v1 or Tiny v2 mappings (plain `.tiny` or Fabric `intermediary-*.jar`) into (mojang/named -> intermediary)."""
        if tiny_path.suffix == ".jar" or zipfile.is_zipfile(tiny_path):
            with zipfile.ZipFile(tiny_path, "r") as zf:
                tiny_member = next(
                    (n for n in zf.namelist() if n.endswith(".tiny")),
                    None,
                )
                if tiny_member is None:
                    return
                lines = zf.read(tiny_member).decode("utf-8", errors="replace").splitlines()
        else:
            lines = tiny_path.read_text(encoding="utf-8", errors="replace").splitlines()
        if not lines:
            return
        header = lines[0].split("\t")
        if header[0] == "v1":
            # v1\tofficial\tintermediary[\tnamed]
            namespaces = header[1:]
            inter_idx = namespaces.index("intermediary") if "intermediary" in namespaces else 1
            named_idx = namespaces.index("named") if "named" in namespaces else 0
            use_proguard = named_idx == 0 and proguard is not None
            for line in lines[1:]:
                parts = line.split("\t")
                if not parts:
                    continue
                if parts[0] == "CLASS" and len(parts) > max(inter_idx, named_idx) + 1:
                    src = parts[1 + named_idx]
                    if use_proguard:
                        src = proguard.map_class(src)
                    dst = parts[1 + inter_idx]
                    self.class_map[src] = dst
                elif parts[0] == "METHOD" and len(parts) >= 5:
                    owner = proguard.map_class(parts[1]) if use_proguard else parts[1]
                    desc = proguard.map_descriptor(parts[2]) if use_proguard else parts[2]
                    src_name = parts[3 + named_idx]
                    if use_proguard:
                        src_name, desc = proguard.map_method(parts[1], parts[3], parts[2])
                    dst_name = parts[3 + inter_idx]
                    self.method_map[(owner, src_name, desc)] = dst_name
                elif parts[0] == "FIELD" and len(parts) >= 5:
                    owner = proguard.map_class(parts[1]) if use_proguard else parts[1]
                    desc = proguard.map_descriptor(parts[2]) if use_proguard else parts[2]
                    src_name = parts[3 + named_idx]
                    if use_proguard:
                        src_name, desc = proguard.map_field(parts[1], parts[3], parts[2])
                    dst_name = parts[3 + inter_idx]
                    self.field_map[(owner, src_name, desc)] = dst_name
        elif header[0] == "tiny" and len(header) >= 5:
            # tiny\t2\t0\t<ns0>\t<ns1>...
            namespaces = header[3:]
            inter_idx = namespaces.index("intermediary") if "intermediary" in namespaces else 1
            named_idx = namespaces.index("named") if "named" in namespaces else 0
            use_proguard = named_idx == 0 and proguard is not None
            cur_obf = ""
            cur_src = ""
            for line in lines[1:]:
                if not line or line.startswith("\t\t"):
                    continue
                if line.startswith("c\t"):
                    parts = line.split("\t")
                    if len(parts) > max(inter_idx, named_idx) + 1:
                        cur_obf = parts[1]
                        cur_src = proguard.map_class(cur_obf) if use_proguard else parts[1 + named_idx]
                        self.class_map[cur_src] = parts[1 + inter_idx]
                elif line.startswith("\tm\t") and cur_src:
                    parts = line.lstrip("\t").split("\t")
                    if len(parts) > max(inter_idx, named_idx) + 2:
                        raw_desc = parts[1]
                        if use_proguard:
                            mname, mdesc = proguard.map_method(cur_obf, parts[2], raw_desc)
                        else:
                            mname, mdesc = parts[2 + named_idx], raw_desc
                        self.method_map[(cur_src, mname, mdesc)] = parts[2 + inter_idx]
                elif line.startswith("\tf\t") and cur_src:
                    parts = line.lstrip("\t").split("\t")
                    if len(parts) > max(inter_idx, named_idx) + 2:
                        raw_desc = parts[1]
                        if use_proguard:
                            fname, fdesc = proguard.map_field(cur_obf, parts[2], raw_desc)
                        else:
                            fname, fdesc = parts[2 + named_idx], raw_desc
                        self.field_map[(cur_src, fname, fdesc)] = parts[2 + inter_idx]

    def project_descriptor(self, desc: str) -> str:
        out: List[str] = []
        i = 0
        n = len(desc)
        while i < n:
            if desc[i] == "L":
                end = desc.find(";", i + 1)
                if end == -1:
                    out.append(desc[i:])
                    break
                cls = desc[i + 1 : end]
                out.append("L")
                out.append(self.class_map.get(cls, cls))
                out.append(";")
                i = end + 1
            else:
                out.append(desc[i])
                i += 1
        return "".join(out)

    def project_surface(
        self,
        full_surface: Dict[str, object],
        fabric_core_path: Path,
    ) -> Dict[str, object]:
        fabric_core = json.loads(fabric_core_path.read_text(encoding="utf-8"))
        out_classes: Dict[str, dict] = {}
        for cname, row in fabric_core.get("classes", {}).items():
            copied = dict(row)
            copied.setdefault("backing", "backed_core")
            out_classes[cname] = copied

        for src_cls, row in full_surface.get("classes", {}).items():
            if not src_cls.startswith("net/minecraft/"):
                continue
            inter_cls = self.class_map.get(src_cls)
            if not inter_cls:
                continue
            backing = row.get("backing", "signature_only_unbacked")
            proj_methods: List[str] = []
            for m in row.get("methods", []):
                if "(" not in m:
                    continue
                open_p = m.index("(")
                mname, mdesc = m[:open_p], m[open_p:]
                mapped_m = self.method_map.get((src_cls, mname, mdesc), mname)
                proj_methods.append(f"{mapped_m}{self.project_descriptor(mdesc)}")
            proj_fields: List[str] = []
            for f in row.get("fields", []):
                if ":" not in f:
                    continue
                fname, fdesc = f.split(":", 1)
                mapped_f = self.field_map.get((src_cls, fname, fdesc), fname)
                proj_fields.append(f"{mapped_f}:{self.project_descriptor(fdesc)}")
            proj_at_fields: List[str] = []
            for f in row.get("at_fields", []):
                if ":" not in f:
                    continue
                fname, fdesc = f.split(":", 1)
                mapped_f = self.field_map.get((src_cls, fname, fdesc), fname)
                proj_at_fields.append(f"{mapped_f}:{self.project_descriptor(fdesc)}")

            existing = out_classes.get(inter_cls)
            if existing is None or BACKING_RANK.get(backing, 0) > BACKING_RANK.get(
                existing.get("backing", "signature_only_unbacked"), 0
            ):
                entry: Dict[str, object] = {
                    "backing": existing["backing"] if existing and existing.get("backing") == "backed_core" else backing,
                    "methods": sorted(set(proj_methods) | set(existing.get("methods", []) if existing else [])),
                    "fields": sorted(set(proj_fields) | set(existing.get("fields", []) if existing else [])),
                }
                merged_at = sorted(set(proj_at_fields) | set(existing.get("at_fields", []) if existing else []))
                if merged_at:
                    entry["at_fields"] = merged_at
                if "super" in row:
                    entry["super"] = self.class_map.get(row["super"], row["super"])
                if "interfaces" in row:
                    entry["interfaces"] = sorted(
                        self.class_map.get(ifc, ifc) for ifc in row["interfaces"]
                    )
                out_classes[inter_cls] = entry

        return {
            "schema_version": 2,
            "minecraft": full_surface.get("minecraft", "1.21.1"),
            "loader": "fabric",
            "provenance": {
                "fabric_core_sha256": sha256_file(fabric_core_path),
                "projected_class_mappings": len(self.class_map),
                "generator_sha256": sha256_file(Path(__file__).resolve()),
            },
            "classes": dict(sorted(out_classes.items())),
        }


def enrich_core_surface_in_place(core_path: Path, neoforge_jars: Sequence[Path]) -> Dict[str, object]:
    """Add clean-room `super`/`interfaces`/`backing` metadata to tracked core surface.

    Uses ONLY clean-room `compat/neoforge-events/java/` sources and pinned
    NeoForge/Bus/FML dependency JARs (never Mojang-derived inputs).
    """
    core_data = json.loads(core_path.read_text(encoding="utf-8"))
    java_hier = parse_java_source_hierarchy(NEOFORGE_DIR / "java")
    nf_extracted: Dict[str, ExtractedClass] = {}
    for jar_path in neoforge_jars:
        nf_extracted.update(
            extract_jar_classes(
                jar_path,
                mapper=None,
                allowed_prefixes=("net/neoforged/",),
            )
        )
    classes = core_data.get("classes", {})
    for cname, spec in classes.items():
        if not isinstance(spec, dict):
            continue
        spec.setdefault("backing", "backed_core")
        super_cls = spec.get("super")
        ifaces: Set[str] = set(spec.get("interfaces", []))
        if cname in java_hier:
            j_sup, j_ifaces = java_hier[cname]
            if not super_cls and j_sup:
                super_cls = j_sup
            ifaces.update(j_ifaces)
        if cname in nf_extracted:
            ext = nf_extracted[cname]
            if ext.super_class and (not super_cls or super_cls == "java/lang/Object"):
                super_cls = ext.super_class
            ifaces.update(ext.interfaces)
        if super_cls:
            spec["super"] = super_cls
        if ifaces:
            spec["interfaces"] = sorted(ifaces)
    return core_data


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(
        description="Extract data-driven Vanilla 1.21.1 + NeoForge 21.1.172 + Fabric shim surface."
    )
    parser.add_argument(
        "--mode",
        choices=("full", "core-enrich"),
        default="full",
        help="`full` writes gitignored local overlay; `core-enrich` updates clean-room core metadata only.",
    )
    parser.add_argument("--core-surface", type=Path, default=DEFAULT_NEOFORGE_CORE)
    parser.add_argument("--vanilla-jar", type=Path, default=None)
    parser.add_argument("--mappings", type=Path, default=None)
    parser.add_argument("--out", type=Path, default=DEFAULT_FULL_OUT)
    parser.add_argument("--fabric-core", type=Path, default=DEFAULT_FABRIC_CORE)
    parser.add_argument("--intermediary-tiny", type=Path, default=None)
    parser.add_argument("--fabric-out", type=Path, default=None)
    parser.add_argument("--no-auto-vanilla", action="store_true")
    parser.add_argument("--no-auto-stdlib", action="store_true")
    parser.add_argument("--stdlib-jar", type=Path, action="append", default=[])
    parser.add_argument("--json-summary", action="store_true")
    args = parser.parse_args(argv)

    neoforge_jars = discover_pinned_neoforge_jars()

    if args.mode == "core-enrich":
        enriched = enrich_core_surface_in_place(args.core_surface, neoforge_jars)
        args.core_surface.write_text(json.dumps(enriched, indent=2) + "\n", encoding="utf-8")
        if args.json_summary:
            print(json.dumps({"mode": "core-enrich", "classes": len(enriched.get("classes", {}))}))
        else:
            print(f"enriched {args.core_surface} ({len(enriched.get('classes', {}))} classes)")
        return 0

    vanilla_jar = args.vanilla_jar
    mappings_path = args.mappings
    neoforge_patched_mc_jar: Optional[Path] = None
    if not args.no_auto_vanilla:
        if vanilla_jar is None:
            vanilla_jar = auto_detect_vanilla_jar()
        if mappings_path is None:
            mappings_path = auto_detect_mappings()
        neoforge_patched_mc_jar = auto_detect_neoforge_patched_mc_jar()

    stdlib_jars = (
        list(args.stdlib_jar)
        if args.no_auto_stdlib
        else discover_runtime_stdlib_jars(args.stdlib_jar)
    )

    surface = build_full_surface(
        core_surface_path=args.core_surface,
        neoforge_jars=neoforge_jars,
        vanilla_jar=vanilla_jar,
        mappings_path=mappings_path,
        stdlib_jars=stdlib_jars,
        neoforge_patched_mc_jar=neoforge_patched_mc_jar,
    )
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(surface, indent=2, sort_keys=False) + "\n", encoding="utf-8")

    fabric_summary = None
    if args.fabric_out is not None:
        projector = IntermediaryProjector()
        projector.load_properties(FABRIC_DIR / "runtime-intermediary.properties")
        tiny_path = args.intermediary_tiny or auto_detect_intermediary_jar()
        proguard = ProguardMapper(mappings_path) if mappings_path and mappings_path.is_file() else None
        if tiny_path and tiny_path.is_file():
            projector.load_tiny(tiny_path, proguard=proguard)
        fabric_surface = projector.project_surface(surface, args.fabric_core)
        args.fabric_out.parent.mkdir(parents=True, exist_ok=True)
        args.fabric_out.write_text(json.dumps(fabric_surface, indent=2) + "\n", encoding="utf-8")
        fabric_summary = {
            "out": str(args.fabric_out),
            "classes": len(fabric_surface["classes"]),
        }

    summary = {
        "mode": "full",
        "out": str(args.out),
        "counts": surface["counts"],
        "vanilla_jar": str(vanilla_jar) if vanilla_jar else None,
        "neoforge_jars": [p.name for p in neoforge_jars],
        "stdlib_jars": [p.name for p in stdlib_jars],
        "fabric": fabric_summary,
    }
    if args.json_summary:
        print(json.dumps(summary, indent=2))
    else:
        c = surface["counts"]
        print(
            f"generated {args.out}: {c['total_classes']} classes "
            f"(backed_core={c['backed_core']}, generated_pure={c['generated_pure']}, "
            f"bytecode_verified_pure={c['bytecode_verified_pure']}, "
            f"generated_delegating={c['generated_delegating']}, "
            f"signature_only_unbacked={c['signature_only_unbacked']})"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
