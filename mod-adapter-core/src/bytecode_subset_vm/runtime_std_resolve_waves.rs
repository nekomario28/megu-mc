// SPDX-License-Identifier: LGPL-3.0-or-later
//! `RuntimeStdOp` resolution, part 2: the Wave 2/3 structural intrinsics and the later
//! runtime-standard families.

use super::*;

impl RuntimeStdOp {
    pub(super) fn resolve_waves(
        is_static: bool,
        class: &str,
        name: &str,
        descriptor: &str,
    ) -> Option<Self> {
        match (is_static, class, name, descriptor) {
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "contains",
                "([Ljava/lang/Object;Ljava/lang/Object;)Z"
                | "([II)Z"
                | "([BB)Z"
                | "([SS)Z"
                | "([CC)Z"
                | "([ZZ)Z"
                | "([FF)Z",
            ) => Some(Self::ArrayUtilsOp(5)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "contains",
                "([JJ)Z" | "([DD)Z",
            ) => Some(Self::ArrayUtilsOp(6)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "remove",
                "([Ljava/lang/Object;I)[Ljava/lang/Object;"
                | "([II)[I"
                | "([BI)[B"
                | "([SI)[S"
                | "([CI)[C"
                | "([ZI)[Z"
                | "([FI)[F"
                | "([JI)[J"
                | "([DI)[D",
            ) => Some(Self::ArrayUtilsOp(7)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "removeElement",
                "([Ljava/lang/Object;Ljava/lang/Object;)[Ljava/lang/Object;"
                | "([II)[I"
                | "([BB)[B"
                | "([SS)[S"
                | "([CC)[C"
                | "([ZZ)[Z"
                | "([FF)[F",
            ) => Some(Self::ArrayUtilsOp(8)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "removeElement",
                "([JJ)[J" | "([DD)[D",
            ) => Some(Self::ArrayUtilsOp(9)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "subarray",
                "([Ljava/lang/Object;II)[Ljava/lang/Object;"
                | "([III)[I"
                | "([BII)[B"
                | "([SII)[S"
                | "([CII)[C"
                | "([ZII)[Z"
                | "([FII)[F"
                | "([JII)[J"
                | "([DII)[D",
            ) => Some(Self::ArrayUtilsOp(10)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "reverse",
                "([Ljava/lang/Object;)V"
                | "([I)V"
                | "([B)V"
                | "([S)V"
                | "([C)V"
                | "([Z)V"
                | "([F)V"
                | "([J)V"
                | "([D)V",
            ) => Some(Self::ArrayUtilsOp(11)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "toObject",
                "([I)[Ljava/lang/Integer;"
                | "([B)[Ljava/lang/Byte;"
                | "([S)[Ljava/lang/Short;"
                | "([C)[Ljava/lang/Character;"
                | "([Z)[Ljava/lang/Boolean;"
                | "([F)[Ljava/lang/Float;"
                | "([J)[Ljava/lang/Long;"
                | "([D)[Ljava/lang/Double;",
            ) => Some(Self::ArrayUtilsOp(12)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "toPrimitive",
                "([Ljava/lang/Integer;)[I"
                | "([Ljava/lang/Byte;)[B"
                | "([Ljava/lang/Short;)[S"
                | "([Ljava/lang/Character;)[C"
                | "([Ljava/lang/Boolean;)[Z"
                | "([Ljava/lang/Float;)[F"
                | "([Ljava/lang/Long;)[J"
                | "([Ljava/lang/Double;)[D",
            ) => Some(Self::ArrayUtilsOp(13)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "clone",
                "([Ljava/lang/Object;)[Ljava/lang/Object;"
                | "([I)[I"
                | "([B)[B"
                | "([S)[S"
                | "([C)[C"
                | "([Z)[Z"
                | "([F)[F"
                | "([J)[J"
                | "([D)[D",
            ) => Some(Self::ArrayUtilsOp(14)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "isEmpty",
                "([Ljava/lang/Object;)Z"
                | "([I)Z"
                | "([B)Z"
                | "([S)Z"
                | "([C)Z"
                | "([Z)Z"
                | "([F)Z"
                | "([J)Z"
                | "([D)Z",
            ) => Some(Self::ArrayUtilsOp(15)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "isNotEmpty",
                "([Ljava/lang/Object;)Z"
                | "([I)Z"
                | "([B)Z"
                | "([S)Z"
                | "([C)Z"
                | "([Z)Z"
                | "([F)Z"
                | "([J)Z"
                | "([D)Z",
            ) => Some(Self::ArrayUtilsOp(16)),
            // Wave 4A: Pure immutable Path/Paths string algebra (zero host disk IO; toFile/register/Files.* stay forbidden)
            (
                true,
                "java/nio/file/Path",
                "of",
                "(Ljava/lang/String;[Ljava/lang/String;)Ljava/nio/file/Path;",
            )
            | (
                true,
                "java/nio/file/Paths",
                "get",
                "(Ljava/lang/String;[Ljava/lang/String;)Ljava/nio/file/Path;",
            ) => Some(Self::PathOp(0)),
            (
                false,
                "java/nio/file/Path",
                "resolve",
                "(Ljava/lang/String;)Ljava/nio/file/Path;"
                | "(Ljava/nio/file/Path;)Ljava/nio/file/Path;",
            ) => Some(Self::PathOp(1)),
            (
                false,
                "java/nio/file/Path",
                "resolveSibling",
                "(Ljava/lang/String;)Ljava/nio/file/Path;"
                | "(Ljava/nio/file/Path;)Ljava/nio/file/Path;",
            ) => Some(Self::PathOp(2)),
            (false, "java/nio/file/Path", "getParent", "()Ljava/nio/file/Path;") => {
                Some(Self::PathOp(3))
            }
            (false, "java/nio/file/Path", "getFileName", "()Ljava/nio/file/Path;") => {
                Some(Self::PathOp(4))
            }
            (false, "java/nio/file/Path", "getRoot", "()Ljava/nio/file/Path;") => {
                Some(Self::PathOp(5))
            }
            (false, "java/nio/file/Path", "normalize", "()Ljava/nio/file/Path;") => {
                Some(Self::PathOp(6))
            }
            (false, "java/nio/file/Path", "toAbsolutePath", "()Ljava/nio/file/Path;") => {
                Some(Self::PathOp(7))
            }
            (
                false,
                "java/nio/file/Path",
                "relativize",
                "(Ljava/nio/file/Path;)Ljava/nio/file/Path;",
            ) => Some(Self::PathOp(8)),
            (
                false,
                "java/nio/file/Path",
                "startsWith",
                "(Ljava/lang/String;)Z" | "(Ljava/nio/file/Path;)Z",
            ) => Some(Self::PathOp(9)),
            (
                false,
                "java/nio/file/Path",
                "endsWith",
                "(Ljava/lang/String;)Z" | "(Ljava/nio/file/Path;)Z",
            ) => Some(Self::PathOp(10)),
            (false, "java/nio/file/Path", "isAbsolute", "()Z") => Some(Self::PathOp(11)),
            (false, "java/nio/file/Path", "getNameCount", "()I") => Some(Self::PathOp(12)),
            (false, "java/nio/file/Path", "getName", "(I)Ljava/nio/file/Path;") => {
                Some(Self::PathOp(13))
            }
            (false, "java/nio/file/Path", "subpath", "(II)Ljava/nio/file/Path;") => {
                Some(Self::PathOp(14))
            }
            (
                false,
                "java/nio/file/Path",
                "compareTo",
                "(Ljava/nio/file/Path;)I" | "(Ljava/lang/Object;)I",
            ) => Some(Self::PathOp(15)),
            (false, "java/nio/file/Path", "toString", "()Ljava/lang/String;") => {
                Some(Self::PathOp(16))
            }
            // Wave 4A: Deterministic sandboxed System.getProperty + read-only Runtime CPU/memory probes
            (true, "java/lang/System", "getProperty", "(Ljava/lang/String;)Ljava/lang/String;") => {
                Some(Self::SystemGetProperty1)
            }
            (
                true,
                "java/lang/System",
                "getProperty",
                "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            ) => Some(Self::SystemGetProperty2),
            (true, "java/lang/Runtime", "getRuntime", "()Ljava/lang/Runtime;") => {
                Some(Self::RuntimeGetRuntime)
            }
            (false, "java/lang/Runtime", "availableProcessors", "()I") => {
                Some(Self::RuntimeAvailableProcessors)
            }
            (false, "java/lang/Runtime", "maxMemory", "()J") => Some(Self::RuntimeMemory(0)),
            (false, "java/lang/Runtime", "totalMemory", "()J") => Some(Self::RuntimeMemory(1)),
            (false, "java/lang/Runtime", "freeMemory", "()J") => Some(Self::RuntimeMemory(2)),
            // Wave 4A: Non-reflective Package metadata + closed-JAR read-only resource streams
            (false, "java/lang/Class", "getPackage", "()Ljava/lang/Package;") => {
                Some(Self::ClassGetPackage)
            }
            (false, "java/lang/Package", "getName", "()Ljava/lang/String;") => {
                Some(Self::PackageGetName)
            }
            (
                false,
                "java/lang/Class",
                "getResourceAsStream",
                "(Ljava/lang/String;)Ljava/io/InputStream;",
            ) => Some(Self::ClassGetResourceAsStream),
            (
                false,
                "java/lang/ClassLoader",
                "getResourceAsStream",
                "(Ljava/lang/String;)Ljava/io/InputStream;",
            ) => Some(Self::ClassLoaderGetResourceAsStream),
            // Wave 4B: Pure Unicode java/text/BreakIterator
            (true, "java/text/BreakIterator", "getLineInstance", "()Ljava/text/BreakIterator;") => {
                Some(Self::BreakIteratorOp(0))
            }
            (
                true,
                "java/text/BreakIterator",
                "getLineInstance",
                "(Ljava/util/Locale;)Ljava/text/BreakIterator;",
            ) => Some(Self::BreakIteratorOp(1)),
            (true, "java/text/BreakIterator", "getWordInstance", "()Ljava/text/BreakIterator;") => {
                Some(Self::BreakIteratorOp(2))
            }
            (
                true,
                "java/text/BreakIterator",
                "getWordInstance",
                "(Ljava/util/Locale;)Ljava/text/BreakIterator;",
            ) => Some(Self::BreakIteratorOp(3)),
            (
                true,
                "java/text/BreakIterator",
                "getCharacterInstance",
                "()Ljava/text/BreakIterator;",
            ) => Some(Self::BreakIteratorOp(4)),
            (
                true,
                "java/text/BreakIterator",
                "getCharacterInstance",
                "(Ljava/util/Locale;)Ljava/text/BreakIterator;",
            ) => Some(Self::BreakIteratorOp(5)),
            (
                true,
                "java/text/BreakIterator",
                "getSentenceInstance",
                "()Ljava/text/BreakIterator;",
            ) => Some(Self::BreakIteratorOp(6)),
            (
                true,
                "java/text/BreakIterator",
                "getSentenceInstance",
                "(Ljava/util/Locale;)Ljava/text/BreakIterator;",
            ) => Some(Self::BreakIteratorOp(7)),
            (false, "java/text/BreakIterator", "setText", "(Ljava/lang/String;)V") => {
                Some(Self::BreakIteratorOp(8))
            }
            (false, "java/text/BreakIterator", "first", "()I") => Some(Self::BreakIteratorOp(9)),
            (false, "java/text/BreakIterator", "last", "()I") => Some(Self::BreakIteratorOp(10)),
            (false, "java/text/BreakIterator", "next", "()I") => Some(Self::BreakIteratorOp(11)),
            (false, "java/text/BreakIterator", "next", "(I)I") => Some(Self::BreakIteratorOp(12)),
            (false, "java/text/BreakIterator", "previous", "()I") => {
                Some(Self::BreakIteratorOp(13))
            }
            (false, "java/text/BreakIterator", "current", "()I") => {
                Some(Self::BreakIteratorOp(14))
            }
            (false, "java/text/BreakIterator", "following", "(I)I") => {
                Some(Self::BreakIteratorOp(15))
            }
            (false, "java/text/BreakIterator", "preceding", "(I)I") => {
                Some(Self::BreakIteratorOp(16))
            }
            (false, "java/text/BreakIterator", "isBoundary", "(I)Z") => {
                Some(Self::BreakIteratorOp(17))
            }
            // Wave 4B: Pure joptsimple/internal/Strings
            (true, "joptsimple/internal/Strings", "repeat", "(CI)Ljava/lang/String;") => {
                Some(Self::JoptStringsOp(0))
            }
            (true, "joptsimple/internal/Strings", "isNullOrEmpty", "(Ljava/lang/String;)Z") => {
                Some(Self::JoptStringsOp(1))
            }
            (
                true,
                "joptsimple/internal/Strings",
                "join",
                "(Ljava/lang/Iterable;Ljava/lang/String;)Ljava/lang/String;"
                | "([Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            ) => Some(Self::JoptStringsOp(2)),
            // Wave 4B: Pure net/minecraft/Util shuffle / random / iterable helpers
            (
                true,
                "net/minecraft/Util",
                "shuffle",
                "(Ljava/util/List;Lnet/minecraft/util/RandomSource;)V",
            ) => Some(Self::UtilWave4Op(0)),
            (
                true,
                "net/minecraft/Util",
                "shuffledCopy",
                "([Ljava/lang/Object;Lnet/minecraft/util/RandomSource;)Ljava/util/List;"
                | "(Lit/unimi/dsi/fastutil/objects/ObjectArrayList;Lnet/minecraft/util/RandomSource;)Ljava/util/List;",
            ) => Some(Self::UtilWave4Op(1)),
            (
                true,
                "net/minecraft/Util",
                "getRandom",
                "(Ljava/util/List;Lnet/minecraft/util/RandomSource;)Ljava/lang/Object;"
                | "([Ljava/lang/Object;Lnet/minecraft/util/RandomSource;)Ljava/lang/Object;",
            ) => Some(Self::UtilWave4Op(2)),
            (
                true,
                "net/minecraft/Util",
                "getRandomSafe",
                "(Ljava/util/List;Lnet/minecraft/util/RandomSource;)Ljava/util/Optional;",
            ) => Some(Self::UtilWave4Op(3)),
            (
                true,
                "net/minecraft/Util",
                "findNextInIterable",
                "(Ljava/lang/Iterable;Ljava/lang/Object;)Ljava/lang/Object;",
            ) => Some(Self::UtilWave4Op(4)),
            (
                true,
                "net/minecraft/Util",
                "findPreviousInIterable",
                "(Ljava/lang/Iterable;Ljava/lang/Object;)Ljava/lang/Object;",
            ) => Some(Self::UtilWave4Op(5)),
            // Wave 4B: Single-thread hook-local java/lang/ThreadLocal & Netty FastThreadLocal
            (
                true,
                "java/lang/ThreadLocal",
                "withInitial",
                "(Ljava/util/function/Supplier;)Ljava/lang/ThreadLocal;",
            ) => Some(Self::ThreadLocalOp(0)),
            (
                false,
                "java/lang/ThreadLocal" | "io/netty/util/concurrent/FastThreadLocal",
                "get",
                "()Ljava/lang/Object;",
            ) => Some(Self::ThreadLocalOp(1)),
            (
                false,
                "java/lang/ThreadLocal" | "io/netty/util/concurrent/FastThreadLocal",
                "set",
                "(Ljava/lang/Object;)V",
            ) => Some(Self::ThreadLocalOp(2)),
            (
                false,
                "java/lang/ThreadLocal" | "io/netty/util/concurrent/FastThreadLocal",
                "remove",
                "()V",
            ) => Some(Self::ThreadLocalOp(3)),
            // Wave 4B: Collection.removeAll/retainAll, ArrayList.trimToSize/ensureCapacity, ListIterator bidirectional ops
            (
                false,
                "java/util/Collection"
                | "java/util/AbstractCollection"
                | "java/util/AbstractList"
                | "java/util/AbstractSet"
                | "java/util/List"
                | "java/util/ArrayList"
                | "java/util/LinkedList"
                | "java/util/Set"
                | "java/util/HashSet"
                | "java/util/LinkedHashSet"
                | "java/util/TreeSet"
                | "java/util/Queue"
                | "java/util/Deque"
                | "java/util/ArrayDeque",
                "removeAll",
                "(Ljava/util/Collection;)Z",
            ) => Some(Self::CollectionExtraOp(0)),
            (
                false,
                "java/util/Collection"
                | "java/util/AbstractCollection"
                | "java/util/AbstractList"
                | "java/util/AbstractSet"
                | "java/util/List"
                | "java/util/ArrayList"
                | "java/util/LinkedList"
                | "java/util/Set"
                | "java/util/HashSet"
                | "java/util/LinkedHashSet"
                | "java/util/TreeSet"
                | "java/util/Queue"
                | "java/util/Deque"
                | "java/util/ArrayDeque",
                "retainAll",
                "(Ljava/util/Collection;)Z",
            ) => Some(Self::CollectionExtraOp(1)),
            (false, "java/util/ArrayList", "trimToSize", "()V") => {
                Some(Self::CollectionExtraOp(2))
            }
            (false, "java/util/ArrayList", "ensureCapacity", "(I)V") => {
                Some(Self::CollectionExtraOp(3))
            }
            (false, "java/util/ListIterator", "set", "(Ljava/lang/Object;)V") => {
                Some(Self::CollectionExtraOp(4))
            }
            (false, "java/util/ListIterator", "add", "(Ljava/lang/Object;)V") => {
                Some(Self::CollectionExtraOp(5))
            }
            (false, "java/util/ListIterator", "hasPrevious", "()Z") => {
                Some(Self::CollectionExtraOp(6))
            }
            (false, "java/util/ListIterator", "previous", "()Ljava/lang/Object;") => {
                Some(Self::CollectionExtraOp(7))
            }
            (false, "java/util/ListIterator", "nextIndex", "()I") => {
                Some(Self::CollectionExtraOp(8))
            }
            (false, "java/util/ListIterator", "previousIndex", "()I") => {
                Some(Self::CollectionExtraOp(9))
            }
            // Wave 4B: Optional.or(Supplier), Stream.builder/generate, DateTimeFormatter
            (
                false,
                "java/util/Optional",
                "or",
                "(Ljava/util/function/Supplier;)Ljava/util/Optional;",
            ) => Some(Self::OptionalOr),
            (true, "java/util/stream/Stream", "builder", "()Ljava/util/stream/Stream$Builder;") => {
                Some(Self::StreamWave4Op(0))
            }
            (
                false,
                "java/util/stream/Stream$Builder",
                "add",
                "(Ljava/lang/Object;)Ljava/util/stream/Stream$Builder;",
            ) => Some(Self::StreamWave4Op(1)),
            (false, "java/util/stream/Stream$Builder", "accept", "(Ljava/lang/Object;)V") => {
                Some(Self::StreamWave4Op(2))
            }
            (false, "java/util/stream/Stream$Builder", "build", "()Ljava/util/stream/Stream;") => {
                Some(Self::StreamWave4Op(3))
            }
            (
                true,
                "java/util/stream/Stream",
                "generate",
                "(Ljava/util/function/Supplier;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamWave4Op(4)),
            (
                true,
                "java/time/format/DateTimeFormatter",
                "ofPattern",
                "(Ljava/lang/String;)Ljava/time/format/DateTimeFormatter;",
            ) => Some(Self::DateTimeFormatterOp(0)),
            (
                true,
                "java/time/format/DateTimeFormatter",
                "ofPattern",
                "(Ljava/lang/String;Ljava/util/Locale;)Ljava/time/format/DateTimeFormatter;",
            ) => Some(Self::DateTimeFormatterOp(1)),
            (
                false,
                "java/time/format/DateTimeFormatter",
                "format",
                "(Ljava/time/temporal/TemporalAccessor;)Ljava/lang/String;",
            ) => Some(Self::DateTimeFormatterOp(2)),
            // Wave 5: Constant-target safe ObfuscationReflectionHelper (verified compile-time constant Class + field name)
            (
                true,
                "net/neoforged/fml/util/ObfuscationReflectionHelper"
                | "net/minecraftforge/fml/util/ObfuscationReflectionHelper",
                "getPrivateValue",
                "(Ljava/lang/Class;Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/Object;",
            ) => Some(Self::ObfReflGetPrivateValue),
            (
                true,
                "net/neoforged/fml/util/ObfuscationReflectionHelper"
                | "net/minecraftforge/fml/util/ObfuscationReflectionHelper",
                "setPrivateValue",
                "(Ljava/lang/Class;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/String;)V",
            ) => Some(Self::ObfReflSetPrivateValue),
            // Wave 5: ServiceLoader.stream() & ServiceLoader$Provider
            (false, "java/util/ServiceLoader", "stream", "()Ljava/util/stream/Stream;") => {
                Some(Self::ServiceLoaderStreamOp(0))
            }
            (false, "java/util/ServiceLoader$Provider", "get", "()Ljava/lang/Object;") => {
                Some(Self::ServiceLoaderStreamOp(1))
            }
            (false, "java/util/ServiceLoader$Provider", "type", "()Ljava/lang/Class;") => {
                Some(Self::ServiceLoaderStreamOp(2))
            }
            // Wave 5: Non-reflective closed-pool RuntimeVisibleAnnotations queries
            (false, "java/lang/Class", "isAnnotationPresent", "(Ljava/lang/Class;)Z") => {
                Some(Self::ClassAnnotationOp(0))
            }
            (
                false,
                "java/lang/Class",
                "getAnnotation",
                "(Ljava/lang/Class;)Ljava/lang/annotation/Annotation;",
            ) => Some(Self::ClassAnnotationOp(1)),
            (
                false,
                "java/lang/Class",
                "getDeclaredAnnotation",
                "(Ljava/lang/Class;)Ljava/lang/annotation/Annotation;",
            ) => Some(Self::ClassAnnotationOp(2)),
            (
                false,
                "java/lang/Class",
                "getAnnotationsByType",
                "(Ljava/lang/Class;)[Ljava/lang/annotation/Annotation;",
            ) => Some(Self::ClassAnnotationOp(3)),
            (
                false,
                "java/lang/Class",
                "getDeclaredAnnotationsByType",
                "(Ljava/lang/Class;)[Ljava/lang/annotation/Annotation;",
            ) => Some(Self::ClassAnnotationOp(4)),
            // Wave 5: Pure RFC-3986 java/net/URI string algebra (ZERO network/DNS/toURL)
            (true, "java/net/URI", "create", "(Ljava/lang/String;)Ljava/net/URI;") => {
                Some(Self::UriOp(0))
            }
            (false, "java/net/URI", "getScheme", "()Ljava/lang/String;") => Some(Self::UriOp(1)),
            (false, "java/net/URI", "getHost", "()Ljava/lang/String;") => Some(Self::UriOp(2)),
            (false, "java/net/URI", "getPort", "()I") => Some(Self::UriOp(3)),
            (false, "java/net/URI", "getPath", "()Ljava/lang/String;") => Some(Self::UriOp(4)),
            (false, "java/net/URI", "getRawPath", "()Ljava/lang/String;") => Some(Self::UriOp(5)),
            (false, "java/net/URI", "getQuery", "()Ljava/lang/String;") => Some(Self::UriOp(6)),
            (false, "java/net/URI", "getRawQuery", "()Ljava/lang/String;") => Some(Self::UriOp(7)),
            (false, "java/net/URI", "getFragment", "()Ljava/lang/String;") => Some(Self::UriOp(8)),
            (false, "java/net/URI", "getSchemeSpecificPart", "()Ljava/lang/String;") => {
                Some(Self::UriOp(9))
            }
            (false, "java/net/URI", "getAuthority", "()Ljava/lang/String;") => {
                Some(Self::UriOp(10))
            }
            (false, "java/net/URI", "isAbsolute", "()Z") => Some(Self::UriOp(11)),
            (false, "java/net/URI", "isOpaque", "()Z") => Some(Self::UriOp(12)),
            (false, "java/net/URI", "normalize", "()Ljava/net/URI;") => Some(Self::UriOp(13)),
            (false, "java/net/URI", "toASCIIString", "()Ljava/lang/String;") => {
                Some(Self::UriOp(14))
            }
            (
                false,
                "java/net/URI",
                "resolve",
                "(Ljava/lang/String;)Ljava/net/URI;" | "(Ljava/net/URI;)Ljava/net/URI;",
            ) => Some(Self::UriOp(15)),
            (false, "java/net/URI", "relativize", "(Ljava/net/URI;)Ljava/net/URI;") => {
                Some(Self::UriOp(16))
            }
            (
                false,
                "java/net/URI",
                "compareTo",
                "(Ljava/net/URI;)I" | "(Ljava/lang/Object;)I",
            ) => Some(Self::UriOp(17)),
            // Wave 5: Pure immutable org/objectweb/asm/Type descriptor wrapper (ClassWriter/ClassVisitor remain forbidden)
            (true, "org/objectweb/asm/Type", "getType", "(Ljava/lang/Class;)Lorg/objectweb/asm/Type;") => {
                Some(Self::AsmTypeOp(0))
            }
            (true, "org/objectweb/asm/Type", "getType", "(Ljava/lang/String;)Lorg/objectweb/asm/Type;") => {
                Some(Self::AsmTypeOp(1))
            }
            (
                true,
                "org/objectweb/asm/Type",
                "getObjectType",
                "(Ljava/lang/String;)Lorg/objectweb/asm/Type;",
            ) => Some(Self::AsmTypeOp(2)),
            (true, "org/objectweb/asm/Type", "getInternalName", "(Ljava/lang/Class;)Ljava/lang/String;") => {
                Some(Self::AsmTypeOp(3))
            }
            (true, "org/objectweb/asm/Type", "getDescriptor", "(Ljava/lang/Class;)Ljava/lang/String;") => {
                Some(Self::AsmTypeOp(4))
            }
            (false, "org/objectweb/asm/Type", "getInternalName", "()Ljava/lang/String;") => {
                Some(Self::AsmTypeOp(5))
            }
            (false, "org/objectweb/asm/Type", "getDescriptor", "()Ljava/lang/String;") => {
                Some(Self::AsmTypeOp(6))
            }
            (false, "org/objectweb/asm/Type", "getClassName", "()Ljava/lang/String;") => {
                Some(Self::AsmTypeOp(7))
            }
            (false, "org/objectweb/asm/Type", "getSort", "()I") => Some(Self::AsmTypeOp(8)),
            (false, "org/objectweb/asm/Type", "getSize", "()I") => Some(Self::AsmTypeOp(9)),
            (false, "org/objectweb/asm/Type", "getDimensions", "()I") => Some(Self::AsmTypeOp(10)),
            (false, "org/objectweb/asm/Type", "getElementType", "()Lorg/objectweb/asm/Type;") => {
                Some(Self::AsmTypeOp(11))
            }
            (
                true,
                "org/objectweb/asm/Type",
                "getReturnType",
                "(Ljava/lang/String;)Lorg/objectweb/asm/Type;",
            )
            | (false, "org/objectweb/asm/Type", "getReturnType", "()Lorg/objectweb/asm/Type;") => {
                Some(Self::AsmTypeOp(12))
            }
            (
                true,
                "org/objectweb/asm/Type",
                "getArgumentTypes",
                "(Ljava/lang/String;)[Lorg/objectweb/asm/Type;",
            )
            | (
                false,
                "org/objectweb/asm/Type",
                "getArgumentTypes",
                "()[Lorg/objectweb/asm/Type;",
            ) => Some(Self::AsmTypeOp(13)),
            (
                true,
                "org/objectweb/asm/Type",
                "getMethodDescriptor",
                "(Lorg/objectweb/asm/Type;[Lorg/objectweb/asm/Type;)Ljava/lang/String;",
            ) => Some(Self::AsmTypeOp(14)),
            // Wave 5: Closed-JAR immutable java/util/ResourceBundle
            (true, "java/util/ResourceBundle", "getBundle", "(Ljava/lang/String;)Ljava/util/ResourceBundle;") => {
                Some(Self::ResourceBundleOp(0))
            }
            (
                true,
                "java/util/ResourceBundle",
                "getBundle",
                "(Ljava/lang/String;Ljava/util/Locale;)Ljava/util/ResourceBundle;",
            ) => Some(Self::ResourceBundleOp(1)),
            (
                true,
                "java/util/ResourceBundle",
                "getBundle",
                "(Ljava/lang/String;Ljava/util/Locale;Ljava/lang/ClassLoader;)Ljava/util/ResourceBundle;",
            ) => Some(Self::ResourceBundleOp(2)),
            (false, "java/util/ResourceBundle", "getString", "(Ljava/lang/String;)Ljava/lang/String;") => {
                Some(Self::ResourceBundleOp(3))
            }
            (false, "java/util/ResourceBundle", "containsKey", "(Ljava/lang/String;)Z") => {
                Some(Self::ResourceBundleOp(4))
            }
            (false, "java/util/ResourceBundle", "keySet", "()Ljava/util/Set;") => {
                Some(Self::ResourceBundleOp(5))
            }
            (false, "java/util/ResourceBundle", "getObject", "(Ljava/lang/String;)Ljava/lang/Object;") => {
                Some(Self::ResourceBundleOp(6))
            }
            // Wave 5: Guava AtomicDouble (single-thread hook-local cell)
            (false, "com/google/common/util/concurrent/AtomicDouble", "get" | "doubleValue", "()D") => {
                Some(Self::AtomicDoubleOp(0))
            }
            (false, "com/google/common/util/concurrent/AtomicDouble", "set" | "lazySet", "(D)V") => {
                Some(Self::AtomicDoubleOp(1))
            }
            (false, "com/google/common/util/concurrent/AtomicDouble", "getAndSet", "(D)D") => {
                Some(Self::AtomicDoubleOp(2))
            }
            (false, "com/google/common/util/concurrent/AtomicDouble", "addAndGet", "(D)D") => {
                Some(Self::AtomicDoubleOp(3))
            }
            (false, "com/google/common/util/concurrent/AtomicDouble", "getAndAdd", "(D)D") => {
                Some(Self::AtomicDoubleOp(4))
            }
            (false, "com/google/common/util/concurrent/AtomicDouble", "compareAndSet" | "weakCompareAndSet", "(DD)Z") => {
                Some(Self::AtomicDoubleOp(5))
            }
            (false, "com/google/common/util/concurrent/AtomicDouble", "intValue", "()I") => {
                Some(Self::AtomicDoubleOp(6))
            }
            (false, "com/google/common/util/concurrent/AtomicDouble", "longValue", "()J") => {
                Some(Self::AtomicDoubleOp(7))
            }
            (false, "com/google/common/util/concurrent/AtomicDouble", "floatValue", "()F") => {
                Some(Self::AtomicDoubleOp(8))
            }
            // Wave 5: Util.isSymmetrical + Connection safe read-only queries + Throwable.setStackTrace
            (true, "net/minecraft/Util", "isSymmetrical", "(IILjava/util/List;)Z") => {
                Some(Self::UtilIsSymmetrical)
            }
            (false, "net/minecraft/network/Connection", "isConnected", "()Z") => {
                Some(Self::ConnectionQueryOp(0))
            }
            (false, "net/minecraft/network/Connection", "isMemoryConnection", "()Z") => {
                Some(Self::ConnectionQueryOp(1))
            }
            (false, "net/minecraft/network/Connection", "isEncrypted", "()Z") => {
                Some(Self::ConnectionQueryOp(2))
            }
            (
                false,
                "net/minecraft/network/Connection",
                "getReceiving",
                "()Lnet/minecraft/network/protocol/PacketFlow;",
            ) => Some(Self::ConnectionQueryOp(3)),
            (
                false,
                "net/minecraft/network/Connection",
                "getSending",
                "()Lnet/minecraft/network/protocol/PacketFlow;",
            ) => Some(Self::ConnectionQueryOp(4)),
            (false, "net/minecraft/network/Connection", "isConnecting", "()Z") => {
                Some(Self::ConnectionQueryOp(5))
            }
            (
                false,
                "java/lang/Throwable" | "java/lang/Exception" | "java/lang/RuntimeException",
                "setStackTrace",
                "([Ljava/lang/StackTraceElement;)V",
            ) => Some(Self::ThrowableSetStackTrace),
            // Wave 5: Map$Entry comparators & setValue
            (true, "java/util/Map$Entry", "comparingByKey", "()Ljava/util/Comparator;") => {
                Some(Self::MapEntryWave5Op(0))
            }
            (true, "java/util/Map$Entry", "comparingByValue", "()Ljava/util/Comparator;") => {
                Some(Self::MapEntryWave5Op(1))
            }
            (
                true,
                "java/util/Map$Entry",
                "comparingByKey",
                "(Ljava/util/Comparator;)Ljava/util/Comparator;",
            ) => Some(Self::MapEntryWave5Op(2)),
            (
                true,
                "java/util/Map$Entry",
                "comparingByValue",
                "(Ljava/util/Comparator;)Ljava/util/Comparator;",
            ) => Some(Self::MapEntryWave5Op(3)),
            (
                false,
                "java/util/Map$Entry"
                | "java/util/AbstractMap$SimpleEntry"
                | "java/util/AbstractMap$SimpleImmutableEntry",
                "setValue",
                "(Ljava/lang/Object;)Ljava/lang/Object;",
            ) => Some(Self::MapEntryWave5Op(4)),
            // Wave 5: Functional interface combinators
            (false, "java/util/function/Predicate", "negate", "()Ljava/util/function/Predicate;") => {
                Some(Self::FuncCombinatorOp(0))
            }
            (
                false,
                "java/util/function/Predicate",
                "and",
                "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;",
            ) => Some(Self::FuncCombinatorOp(1)),
            (
                false,
                "java/util/function/Predicate",
                "or",
                "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;",
            ) => Some(Self::FuncCombinatorOp(2)),
            (
                true,
                "java/util/function/Predicate",
                "not",
                "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;",
            ) => Some(Self::FuncCombinatorOp(3)),
            (
                true,
                "java/util/function/Predicate",
                "isEqual",
                "(Ljava/lang/Object;)Ljava/util/function/Predicate;",
            ) => Some(Self::FuncCombinatorOp(4)),
            (
                false,
                "java/util/function/Function" | "java/util/function/UnaryOperator",
                "andThen",
                "(Ljava/util/function/Function;)Ljava/util/function/Function;",
            ) => Some(Self::FuncCombinatorOp(5)),
            (
                false,
                "java/util/function/Function" | "java/util/function/UnaryOperator",
                "compose",
                "(Ljava/util/function/Function;)Ljava/util/function/Function;",
            ) => Some(Self::FuncCombinatorOp(6)),
            (
                false,
                "java/util/function/Consumer",
                "andThen",
                "(Ljava/util/function/Consumer;)Ljava/util/function/Consumer;",
            ) => Some(Self::FuncCombinatorOp(7)),
            (
                false,
                "java/util/function/BiConsumer",
                "andThen",
                "(Ljava/util/function/BiConsumer;)Ljava/util/function/BiConsumer;",
            ) => Some(Self::FuncCombinatorOp(8)),
            (
                false,
                "java/util/function/BiPredicate",
                "negate",
                "()Ljava/util/function/BiPredicate;",
            ) => Some(Self::FuncCombinatorOp(9)),
            (
                false,
                "java/util/function/BiPredicate",
                "and",
                "(Ljava/util/function/BiPredicate;)Ljava/util/function/BiPredicate;",
            ) => Some(Self::FuncCombinatorOp(10)),
            (
                false,
                "java/util/function/BiPredicate",
                "or",
                "(Ljava/util/function/BiPredicate;)Ljava/util/function/BiPredicate;",
            ) => Some(Self::FuncCombinatorOp(11)),
            // Wave 5: Stream.iterator / spliterator, Collection.containsAll, Map.replaceAll, Format.format
            (
                false,
                "java/util/stream/Stream"
                | "java/util/stream/BaseStream"
                | "java/util/stream/IntStream"
                | "java/util/stream/LongStream"
                | "java/util/stream/DoubleStream",
                "iterator",
                "()Ljava/util/Iterator;"
                | "()Ljava/util/PrimitiveIterator$OfInt;"
                | "()Ljava/util/PrimitiveIterator$OfLong;"
                | "()Ljava/util/PrimitiveIterator$OfDouble;",
            ) => Some(Self::StreamWave5Op(0)),
            (
                false,
                "java/util/stream/Stream"
                | "java/util/stream/BaseStream"
                | "java/util/stream/IntStream"
                | "java/util/stream/LongStream"
                | "java/util/stream/DoubleStream",
                "spliterator",
                "()Ljava/util/Spliterator;"
                | "()Ljava/util/Spliterator$OfInt;"
                | "()Ljava/util/Spliterator$OfLong;"
                | "()Ljava/util/Spliterator$OfDouble;",
            ) => Some(Self::StreamWave5Op(1)),
            (
                false,
                "java/util/Collection"
                | "java/util/AbstractCollection"
                | "java/util/AbstractList"
                | "java/util/AbstractSet"
                | "java/util/List"
                | "java/util/ArrayList"
                | "java/util/LinkedList"
                | "java/util/Set"
                | "java/util/HashSet"
                | "java/util/LinkedHashSet"
                | "java/util/TreeSet",
                "containsAll",
                "(Ljava/util/Collection;)Z",
            ) => Some(Self::CollectionWave5Op(0)),
            (
                false,
                "java/util/Map"
                | "java/util/AbstractMap"
                | "java/util/HashMap"
                | "java/util/LinkedHashMap"
                | "java/util/TreeMap"
                | "java/util/concurrent/ConcurrentHashMap"
                | "java/util/concurrent/ConcurrentMap",
                "replaceAll",
                "(Ljava/util/function/BiFunction;)V",
            ) => Some(Self::CollectionWave5Op(1)),
            // Wave 5: org/slf4j/event/Level enum methods
            (true, "org/slf4j/event/Level", "values", "()[Lorg/slf4j/event/Level;") => {
                Some(Self::Slf4jLevelOp(0))
            }
            (true, "org/slf4j/event/Level", "valueOf", "(Ljava/lang/String;)Lorg/slf4j/event/Level;") => {
                Some(Self::Slf4jLevelOp(1))
            }
            (true, "org/slf4j/event/Level", "intToLevel", "(I)Lorg/slf4j/event/Level;") => {
                Some(Self::Slf4jLevelOp(2))
            }
            (false, "org/slf4j/event/Level", "toInt", "()I") => Some(Self::Slf4jLevelOp(3)),
            (false, "org/slf4j/event/Level", "ordinal", "()I") => Some(Self::Slf4jLevelOp(4)),
            (false, "org/slf4j/event/Level", "name", "()Ljava/lang/String;") => {
                Some(Self::Slf4jLevelOp(5))
            }
            (false, "org/slf4j/event/Level", "toString", "()Ljava/lang/String;") => {
                Some(Self::Slf4jLevelOp(6))
            }
            // Wave 5: Kotlin Intrinsics + Forge/NeoForge DistExecutor
            (
                true,
                "kotlin/jvm/internal/Intrinsics",
                "throwUninitializedPropertyAccessException",
                "(Ljava/lang/String;)V",
            ) => Some(Self::KotlinThrowUninitProp),
            (
                true,
                "net/minecraftforge/fml/DistExecutor" | "net/neoforged/fml/DistExecutor",
                "unsafeRunWhenOn" | "safeRunWhenOn" | "runWhenOn",
                "(Lnet/minecraftforge/api/distmarker/Dist;Ljava/util/function/Supplier;)V"
                | "(Lnet/neoforged/api/distmarker/Dist;Ljava/util/function/Supplier;)V",
            ) => Some(Self::DistExecutorRunWhenOn),
            // Wave 5E: Guava ImmutableList/Set/Map/BiMap/Sorted* Builders
            (
                true,
                "com/google/common/collect/ImmutableList",
                "builder",
                "()Lcom/google/common/collect/ImmutableList$Builder;",
            ) => Some(Self::GuavaBuilderOp(0)),
            (
                true,
                "com/google/common/collect/ImmutableList",
                "builderWithExpectedSize",
                "(I)Lcom/google/common/collect/ImmutableList$Builder;",
            ) => Some(Self::GuavaBuilderOp(1)),
            (
                true,
                "com/google/common/collect/ImmutableSet",
                "builder",
                "()Lcom/google/common/collect/ImmutableSet$Builder;",
            )
            | (
                true,
                "com/google/common/collect/ImmutableSortedSet",
                "naturalOrder" | "reverseOrder",
                "()Lcom/google/common/collect/ImmutableSortedSet$Builder;",
            ) => Some(Self::GuavaBuilderOp(2)),
            (
                true,
                "com/google/common/collect/ImmutableSet",
                "builderWithExpectedSize",
                "(I)Lcom/google/common/collect/ImmutableSet$Builder;",
            )
            | (
                true,
                "com/google/common/collect/ImmutableSortedSet",
                "orderedBy",
                "(Ljava/util/Comparator;)Lcom/google/common/collect/ImmutableSortedSet$Builder;",
            ) => Some(Self::GuavaBuilderOp(3)),
            (
                true,
                "com/google/common/collect/ImmutableMap",
                "builder",
                "()Lcom/google/common/collect/ImmutableMap$Builder;",
            )
            | (
                true,
                "com/google/common/collect/ImmutableBiMap",
                "builder",
                "()Lcom/google/common/collect/ImmutableBiMap$Builder;",
            )
            | (
                true,
                "com/google/common/collect/ImmutableSortedMap",
                "naturalOrder" | "reverseOrder",
                "()Lcom/google/common/collect/ImmutableSortedMap$Builder;",
            ) => Some(Self::GuavaBuilderOp(4)),
            (
                true,
                "com/google/common/collect/ImmutableMap",
                "builderWithExpectedSize",
                "(I)Lcom/google/common/collect/ImmutableMap$Builder;",
            )
            | (
                true,
                "com/google/common/collect/ImmutableBiMap",
                "builderWithExpectedSize",
                "(I)Lcom/google/common/collect/ImmutableBiMap$Builder;",
            )
            | (
                true,
                "com/google/common/collect/ImmutableSortedMap",
                "orderedBy",
                "(Ljava/util/Comparator;)Lcom/google/common/collect/ImmutableSortedMap$Builder;",
            ) => Some(Self::GuavaBuilderOp(5)),
            (
                false,
                "com/google/common/collect/ImmutableList$Builder"
                | "com/google/common/collect/ImmutableSet$Builder"
                | "com/google/common/collect/ImmutableSortedSet$Builder"
                | "com/google/common/collect/ImmutableCollection$Builder"
                | "com/google/common/collect/ImmutableCollection$ArrayBasedBuilder",
                "add",
                "(Ljava/lang/Object;)Lcom/google/common/collect/ImmutableList$Builder;"
                | "(Ljava/lang/Object;)Lcom/google/common/collect/ImmutableSet$Builder;"
                | "(Ljava/lang/Object;)Lcom/google/common/collect/ImmutableSortedSet$Builder;"
                | "(Ljava/lang/Object;)Lcom/google/common/collect/ImmutableCollection$Builder;"
                | "(Ljava/lang/Object;)Lcom/google/common/collect/ImmutableCollection$ArrayBasedBuilder;",
            ) => Some(Self::GuavaBuilderOp(6)),
            (
                false,
                "com/google/common/collect/ImmutableList$Builder"
                | "com/google/common/collect/ImmutableSet$Builder"
                | "com/google/common/collect/ImmutableSortedSet$Builder"
                | "com/google/common/collect/ImmutableCollection$Builder"
                | "com/google/common/collect/ImmutableCollection$ArrayBasedBuilder",
                "add" | "addAll",
                "([Ljava/lang/Object;)Lcom/google/common/collect/ImmutableList$Builder;"
                | "([Ljava/lang/Object;)Lcom/google/common/collect/ImmutableSet$Builder;"
                | "([Ljava/lang/Object;)Lcom/google/common/collect/ImmutableSortedSet$Builder;"
                | "([Ljava/lang/Object;)Lcom/google/common/collect/ImmutableCollection$Builder;"
                | "(Ljava/lang/Iterable;)Lcom/google/common/collect/ImmutableList$Builder;"
                | "(Ljava/lang/Iterable;)Lcom/google/common/collect/ImmutableSet$Builder;"
                | "(Ljava/lang/Iterable;)Lcom/google/common/collect/ImmutableSortedSet$Builder;"
                | "(Ljava/lang/Iterable;)Lcom/google/common/collect/ImmutableCollection$Builder;"
                | "(Ljava/util/Iterator;)Lcom/google/common/collect/ImmutableList$Builder;"
                | "(Ljava/util/Iterator;)Lcom/google/common/collect/ImmutableSet$Builder;"
                | "(Ljava/util/Iterator;)Lcom/google/common/collect/ImmutableSortedSet$Builder;"
                | "(Ljava/util/Iterator;)Lcom/google/common/collect/ImmutableCollection$Builder;",
            ) => Some(Self::GuavaBuilderOp(7)),
            (
                false,
                "com/google/common/collect/ImmutableMap$Builder"
                | "com/google/common/collect/ImmutableBiMap$Builder"
                | "com/google/common/collect/ImmutableSortedMap$Builder",
                "put",
                "(Ljava/lang/Object;Ljava/lang/Object;)Lcom/google/common/collect/ImmutableMap$Builder;"
                | "(Ljava/lang/Object;Ljava/lang/Object;)Lcom/google/common/collect/ImmutableBiMap$Builder;"
                | "(Ljava/lang/Object;Ljava/lang/Object;)Lcom/google/common/collect/ImmutableSortedMap$Builder;",
            ) => Some(Self::GuavaBuilderOp(8)),
            (
                false,
                "com/google/common/collect/ImmutableMap$Builder"
                | "com/google/common/collect/ImmutableBiMap$Builder"
                | "com/google/common/collect/ImmutableSortedMap$Builder",
                "put" | "putAll",
                "(Ljava/util/Map$Entry;)Lcom/google/common/collect/ImmutableMap$Builder;"
                | "(Ljava/util/Map$Entry;)Lcom/google/common/collect/ImmutableBiMap$Builder;"
                | "(Ljava/util/Map$Entry;)Lcom/google/common/collect/ImmutableSortedMap$Builder;"
                | "(Ljava/util/Map;)Lcom/google/common/collect/ImmutableMap$Builder;"
                | "(Ljava/util/Map;)Lcom/google/common/collect/ImmutableBiMap$Builder;"
                | "(Ljava/util/Map;)Lcom/google/common/collect/ImmutableSortedMap$Builder;"
                | "(Ljava/lang/Iterable;)Lcom/google/common/collect/ImmutableMap$Builder;"
                | "(Ljava/lang/Iterable;)Lcom/google/common/collect/ImmutableBiMap$Builder;"
                | "(Ljava/lang/Iterable;)Lcom/google/common/collect/ImmutableSortedMap$Builder;",
            ) => Some(Self::GuavaBuilderOp(9)),
            (
                false,
                "com/google/common/collect/ImmutableList$Builder"
                | "com/google/common/collect/ImmutableSet$Builder"
                | "com/google/common/collect/ImmutableSortedSet$Builder"
                | "com/google/common/collect/ImmutableCollection$Builder"
                | "com/google/common/collect/ImmutableMap$Builder"
                | "com/google/common/collect/ImmutableBiMap$Builder"
                | "com/google/common/collect/ImmutableSortedMap$Builder",
                "build" | "buildOrThrow" | "buildKeepingLast",
                "()Lcom/google/common/collect/ImmutableList;"
                | "()Lcom/google/common/collect/ImmutableSet;"
                | "()Lcom/google/common/collect/ImmutableSortedSet;"
                | "()Lcom/google/common/collect/ImmutableCollection;"
                | "()Lcom/google/common/collect/ImmutableMap;"
                | "()Lcom/google/common/collect/ImmutableBiMap;"
                | "()Lcom/google/common/collect/ImmutableSortedMap;",
            ) => Some(Self::GuavaBuilderOp(10)),
            // Wave 5E: org/apache/logging/log4j/Level & StandardLevel
            (true, "org/apache/logging/log4j/Level", "values", "()[Lorg/apache/logging/log4j/Level;")
            | (
                true,
                "org/apache/logging/log4j/spi/StandardLevel",
                "values",
                "()[Lorg/apache/logging/log4j/spi/StandardLevel;",
            ) => Some(Self::Log4jLevelOp(0)),
            (
                true,
                "org/apache/logging/log4j/Level",
                "valueOf" | "toLevel" | "getLevel",
                "(Ljava/lang/String;)Lorg/apache/logging/log4j/Level;",
            )
            | (
                true,
                "org/apache/logging/log4j/spi/StandardLevel",
                "valueOf",
                "(Ljava/lang/String;)Lorg/apache/logging/log4j/spi/StandardLevel;",
            )
            | (
                true,
                "org/apache/logging/log4j/spi/StandardLevel",
                "getStandardLevel",
                "(I)Lorg/apache/logging/log4j/spi/StandardLevel;",
            ) => Some(Self::Log4jLevelOp(1)),
            (
                true,
                "org/apache/logging/log4j/Level",
                "toLevel",
                "(Ljava/lang/String;Lorg/apache/logging/log4j/Level;)Lorg/apache/logging/log4j/Level;",
            ) => Some(Self::Log4jLevelOp(2)),
            (
                false,
                "org/apache/logging/log4j/Level" | "org/apache/logging/log4j/spi/StandardLevel",
                "intLevel",
                "()I",
            ) => Some(Self::Log4jLevelOp(3)),
            (
                false,
                "org/apache/logging/log4j/Level" | "org/apache/logging/log4j/spi/StandardLevel",
                "name" | "toString",
                "()Ljava/lang/String;",
            ) => Some(Self::Log4jLevelOp(4)),
            (
                false,
                "org/apache/logging/log4j/Level",
                "isMoreSpecificThan",
                "(Lorg/apache/logging/log4j/Level;)Z",
            ) => Some(Self::Log4jLevelOp(5)),
            (
                false,
                "org/apache/logging/log4j/Level",
                "isLessSpecificThan",
                "(Lorg/apache/logging/log4j/Level;)Z",
            ) => Some(Self::Log4jLevelOp(6)),
            (
                false,
                "org/apache/logging/log4j/Level",
                "isInRange",
                "(Lorg/apache/logging/log4j/Level;Lorg/apache/logging/log4j/Level;)Z",
            ) => Some(Self::Log4jLevelOp(7)),
            (
                false,
                "org/apache/logging/log4j/Level",
                "getStandardLevel",
                "()Lorg/apache/logging/log4j/spi/StandardLevel;",
            ) => Some(Self::Log4jLevelOp(8)),
            // Wave 5E: java/text/MessageFormat
            (
                true,
                "java/text/MessageFormat",
                "format",
                "(Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
            ) => Some(Self::MessageFormatOp(0)),
            (
                false,
                "java/text/MessageFormat",
                "format",
                "(Ljava/lang/Object;)Ljava/lang/String;"
                | "([Ljava/lang/Object;)Ljava/lang/String;",
            ) => Some(Self::MessageFormatOp(1)),
            // Wave 5E: Pure java/time value types (Instant, ZonedDateTime, OffsetDateTime, LocalDateTime, LocalDate, LocalTime, ZoneId, ZoneOffset)
            (true, "java/time/Instant", "now", "()Ljava/time/Instant;")
            | (true, "java/time/ZonedDateTime", "now", "()Ljava/time/ZonedDateTime;")
            | (true, "java/time/OffsetDateTime", "now", "()Ljava/time/OffsetDateTime;")
            | (true, "java/time/LocalDateTime", "now", "()Ljava/time/LocalDateTime;")
            | (true, "java/time/LocalDate", "now", "()Ljava/time/LocalDate;")
            | (true, "java/time/LocalTime", "now", "()Ljava/time/LocalTime;")
            | (true, "java/time/ZoneId", "systemDefault", "()Ljava/time/ZoneId;") => {
                Some(Self::JavaTimeOp(0))
            }
            (true, "java/time/ZoneId", "of", "(Ljava/lang/String;)Ljava/time/ZoneId;")
            | (true, "java/time/ZoneOffset", "of", "(Ljava/lang/String;)Ljava/time/ZoneOffset;")
            | (true, "java/time/ZoneOffset", "ofTotalSeconds", "(I)Ljava/time/ZoneOffset;")
            | (true, "java/time/Instant", "parse", "(Ljava/lang/CharSequence;)Ljava/time/Instant;")
            | (true, "java/time/ZonedDateTime", "parse", "(Ljava/lang/CharSequence;)Ljava/time/ZonedDateTime;")
            | (true, "java/time/OffsetDateTime", "parse", "(Ljava/lang/CharSequence;)Ljava/time/OffsetDateTime;")
            | (true, "java/time/LocalDateTime", "parse", "(Ljava/lang/CharSequence;)Ljava/time/LocalDateTime;")
            | (true, "java/time/LocalDate", "parse", "(Ljava/lang/CharSequence;)Ljava/time/LocalDate;")
            | (true, "java/time/LocalTime", "parse", "(Ljava/lang/CharSequence;)Ljava/time/LocalTime;")
            | (true, "java/time/ZonedDateTime", "now", "(Ljava/time/ZoneId;)Ljava/time/ZonedDateTime;")
            | (true, "java/time/OffsetDateTime", "now", "(Ljava/time/ZoneId;)Ljava/time/OffsetDateTime;")
            | (true, "java/time/LocalDateTime", "now", "(Ljava/time/ZoneId;)Ljava/time/LocalDateTime;")
            | (true, "java/time/LocalDate", "now", "(Ljava/time/ZoneId;)Ljava/time/LocalDate;")
            | (true, "java/time/LocalTime", "now", "(Ljava/time/ZoneId;)Ljava/time/LocalTime;") => {
                Some(Self::JavaTimeOp(1))
            }
            (true, "java/time/Instant", "ofEpochMilli" | "ofEpochSecond", "(J)Ljava/time/Instant;") => {
                Some(Self::JavaTimeOp(2))
            }
            (
                false,
                "java/time/ZonedDateTime"
                | "java/time/OffsetDateTime"
                | "java/time/chrono/ChronoZonedDateTime",
                "toInstant",
                "()Ljava/time/Instant;",
            )
            | (
                false,
                "java/time/ZonedDateTime" | "java/time/OffsetDateTime",
                "toLocalDateTime",
                "()Ljava/time/LocalDateTime;",
            )
            | (
                false,
                "java/time/ZonedDateTime" | "java/time/OffsetDateTime" | "java/time/LocalDateTime",
                "toLocalDate",
                "()Ljava/time/LocalDate;",
            )
            | (
                false,
                "java/time/ZonedDateTime" | "java/time/OffsetDateTime" | "java/time/LocalDateTime",
                "toLocalTime",
                "()Ljava/time/LocalTime;",
            )
            | (
                false,
                "java/time/ZonedDateTime",
                "toOffsetDateTime",
                "()Ljava/time/OffsetDateTime;",
            )
            | (false, "java/time/ZonedDateTime", "getZone", "()Ljava/time/ZoneId;")
            | (
                false,
                "java/time/ZonedDateTime" | "java/time/OffsetDateTime",
                "getOffset",
                "()Ljava/time/ZoneOffset;",
            )
            | (false, "java/time/ZoneId" | "java/time/ZoneOffset", "getId", "()Ljava/lang/String;") => {
                Some(Self::JavaTimeOp(3))
            }
            (false, "java/time/Instant", "atZone", "(Ljava/time/ZoneId;)Ljava/time/ZonedDateTime;")
            | (false, "java/time/Instant", "atOffset", "(Ljava/time/ZoneOffset;)Ljava/time/OffsetDateTime;")
            | (false, "java/time/LocalDateTime", "atZone", "(Ljava/time/ZoneId;)Ljava/time/ZonedDateTime;")
            | (false, "java/time/LocalDateTime", "atOffset", "(Ljava/time/ZoneOffset;)Ljava/time/OffsetDateTime;")
            | (
                false,
                "java/time/ZonedDateTime",
                "withZoneSameInstant" | "withZoneSameLocal",
                "(Ljava/time/ZoneId;)Ljava/time/ZonedDateTime;",
            )
            | (
                false,
                "java/time/ZonedDateTime"
                | "java/time/OffsetDateTime"
                | "java/time/LocalDateTime"
                | "java/time/LocalDate"
                | "java/time/LocalTime",
                "format",
                "(Ljava/time/format/DateTimeFormatter;)Ljava/lang/String;",
            ) => Some(Self::JavaTimeOp(4)),
            (false, "java/time/Instant", "toEpochMilli" | "getEpochSecond", "()J")
            | (
                false,
                "java/time/ZonedDateTime"
                | "java/time/OffsetDateTime"
                | "java/time/chrono/ChronoZonedDateTime",
                "toEpochSecond",
                "()J",
            )
            | (false, "java/time/LocalDate", "toEpochDay", "()J") => Some(Self::JavaTimeOp(5)),
            (
                false,
                "java/time/Instant"
                | "java/time/ZonedDateTime"
                | "java/time/OffsetDateTime"
                | "java/time/LocalDateTime"
                | "java/time/LocalDate"
                | "java/time/LocalTime"
                | "java/time/ZoneOffset",
                "getNano"
                | "getYear"
                | "getMonthValue"
                | "getDayOfMonth"
                | "getHour"
                | "getMinute"
                | "getSecond"
                | "getTotalSeconds",
                "()I",
            ) => Some(Self::JavaTimeOp(6)),
            (
                true,
                "java/time/ZonedDateTime",
                "ofInstant",
                "(Ljava/time/Instant;Ljava/time/ZoneId;)Ljava/time/ZonedDateTime;",
            )
            | (
                true,
                "java/time/LocalDateTime",
                "ofInstant",
                "(Ljava/time/Instant;Ljava/time/ZoneId;)Ljava/time/LocalDateTime;",
            )
            | (
                true,
                "java/time/OffsetDateTime",
                "ofInstant",
                "(Ljava/time/Instant;Ljava/time/ZoneId;)Ljava/time/OffsetDateTime;",
            )
            | (
                true,
                "java/time/LocalDate",
                "ofInstant",
                "(Ljava/time/Instant;Ljava/time/ZoneId;)Ljava/time/LocalDate;",
            )
            | (
                true,
                "java/time/ZonedDateTime",
                "parse",
                "(Ljava/lang/CharSequence;Ljava/time/format/DateTimeFormatter;)Ljava/time/ZonedDateTime;",
            )
            | (
                true,
                "java/time/LocalDateTime",
                "parse",
                "(Ljava/lang/CharSequence;Ljava/time/format/DateTimeFormatter;)Ljava/time/LocalDateTime;",
            )
            | (
                true,
                "java/time/LocalDate",
                "parse",
                "(Ljava/lang/CharSequence;Ljava/time/format/DateTimeFormatter;)Ljava/time/LocalDate;",
            ) => Some(Self::JavaTimeOp(7)),
            (true, "java/time/LocalDate", "of", "(III)Ljava/time/LocalDate;")
            | (true, "java/time/LocalTime", "of", "(III)Ljava/time/LocalTime;") => {
                Some(Self::JavaTimeOp(8))
            }
            // Wave 5E: Stream.collect(Supplier, BiConsumer, BiConsumer) & Collectors.collectingAndThen
            (
                false,
                "java/util/stream/Stream",
                "collect",
                "(Ljava/util/function/Supplier;Ljava/util/function/BiConsumer;Ljava/util/function/BiConsumer;)Ljava/lang/Object;",
            ) => Some(Self::StreamWave5Op(2)),
            (
                true,
                "java/util/stream/Collectors",
                "collectingAndThen",
                "(Ljava/util/stream/Collector;Ljava/util/function/Function;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsCollectingAndThen),
            // Wave 6: Read-only SecureJar / ModuleDataProvider JAR metadata (NEVER SecureJar.from or open!)
            (
                false,
                "cpw/mods/jarhandling/SecureJar",
                "moduleDataProvider",
                "()Lcpw/mods/jarhandling/SecureJar$ModuleDataProvider;",
            ) => Some(Self::SecureJarOp(0)),
            (false, "cpw/mods/jarhandling/SecureJar", "name", "()Ljava/lang/String;") => {
                Some(Self::SecureJarOp(1))
            }
            (false, "cpw/mods/jarhandling/SecureJar", "getPackages", "()Ljava/util/Set;") => {
                Some(Self::SecureJarOp(2))
            }
            (false, "cpw/mods/jarhandling/SecureJar", "hasSecurityData", "()Z") => {
                Some(Self::SecureJarOp(3))
            }
            (
                false,
                "cpw/mods/jarhandling/SecureJar$ModuleDataProvider",
                "name",
                "()Ljava/lang/String;",
            ) => Some(Self::SecureJarOp(4)),
            (
                false,
                "cpw/mods/jarhandling/SecureJar$ModuleDataProvider",
                "uri",
                "()Ljava/net/URI;",
            ) => Some(Self::SecureJarOp(5)),
            // Wave 6: Pure in-memory URLDecoder/URLEncoder percent-encoding (ZERO sockets/network)
            (
                true,
                "java/net/URLDecoder",
                "decode",
                "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"
                | "(Ljava/lang/String;Ljava/nio/charset/Charset;)Ljava/lang/String;",
            ) => Some(Self::UrlCodecOp(0)),
            (
                true,
                "java/net/URLEncoder",
                "encode",
                "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"
                | "(Ljava/lang/String;Ljava/nio/charset/Charset;)Ljava/lang/String;",
            ) => Some(Self::UrlCodecOp(1)),
            // Wave 6: Stream.close, Iterator.forEachRemaining, IntStream.distinct & reduce
            (
                false,
                "java/util/stream/Stream"
                | "java/util/stream/BaseStream"
                | "java/util/stream/IntStream"
                | "java/util/stream/LongStream"
                | "java/util/stream/DoubleStream",
                "close",
                "()V",
            ) => Some(Self::Wave6StreamIterOp(0)),
            (
                false,
                "java/util/Iterator",
                "forEachRemaining",
                "(Ljava/util/function/Consumer;)V",
            ) => Some(Self::Wave6StreamIterOp(1)),
            (false, "java/util/stream/IntStream", "distinct", "()Ljava/util/stream/IntStream;") => {
                Some(Self::Wave6StreamIterOp(2))
            }
            (
                false,
                "java/util/stream/IntStream",
                "reduce",
                "(Ljava/util/function/IntBinaryOperator;)Ljava/util/OptionalInt;",
            ) => Some(Self::Wave6StreamIterOp(3)),
            (
                false,
                "java/util/stream/IntStream",
                "reduce",
                "(ILjava/util/function/IntBinaryOperator;)I",
            ) => Some(Self::Wave6StreamIterOp(4)),
            // Wave 6: Duration.parse & LocalDate.atStartOfDay
            (true, "java/time/Duration", "parse", "(Ljava/lang/CharSequence;)Ljava/time/Duration;") => {
                Some(Self::DurationParse)
            }
            (false, "java/time/LocalDate", "atStartOfDay", "()Ljava/time/LocalDateTime;") => {
                Some(Self::JavaTimeOp(3))
            }
            (
                false,
                "java/time/LocalDate",
                "atStartOfDay",
                "(Ljava/time/ZoneId;)Ljava/time/ZonedDateTime;",
            ) => Some(Self::JavaTimeOp(4)),
            // Wave 6: Pure hook-local java/util/Observable
            (
                false,
                "java/util/Observable",
                "addObserver" | "deleteObserver",
                "(Ljava/util/Observer;)V",
            ) => Some(Self::ObservableOp(0)),
            (
                false,
                "java/util/Observable",
                "deleteObservers" | "setChanged" | "clearChanged" | "notifyObservers",
                "()V",
            ) => Some(Self::ObservableOp(1)),
            (false, "java/util/Observable", "countObservers", "()I")
            | (false, "java/util/Observable", "hasChanged", "()Z") => Some(Self::ObservableOp(2)),
            (false, "java/util/Observable", "notifyObservers", "(Ljava/lang/Object;)V") => {
                Some(Self::ObservableOp(3))
            }
            // Wave 6: Pure in-memory Properties.load(InputStream|Reader)
            (
                false,
                "java/util/Properties",
                "load",
                "(Ljava/io/InputStream;)V" | "(Ljava/io/Reader;)V",
            ) => Some(Self::PropertiesLoad),
            // Wave 6: Fabric TriState pure 3-value enum
            (
                true,
                "net/fabricmc/fabric/api/util/TriState",
                "of",
                "(Z)Lnet/fabricmc/fabric/api/util/TriState;"
                | "(Ljava/lang/Boolean;)Lnet/fabricmc/fabric/api/util/TriState;",
            ) => Some(Self::TriStateOp(0)),
            (false, "net/fabricmc/fabric/api/util/TriState", "get", "()Z") => {
                Some(Self::TriStateOp(1))
            }
            (false, "net/fabricmc/fabric/api/util/TriState", "orElse", "(Z)Z") => {
                Some(Self::TriStateOp(2))
            }
            (
                false,
                "net/fabricmc/fabric/api/util/TriState",
                "orElseGet",
                "(Ljava/util/function/BooleanSupplier;)Z",
            ) => Some(Self::TriStateOp(3)),
            // Wave 7: Kotlin JDK7+ addSuppressed (native Throwable.addSuppressed on Java 21, zero reflection)
            (
                false,
                "kotlin/internal/PlatformImplementations",
                "addSuppressed",
                "(Ljava/lang/Throwable;Ljava/lang/Throwable;)V",
            ) => Some(Self::KotlinAddSuppressed(0)),
            (
                true,
                "kotlin/ExceptionsKt" | "kotlin/ExceptionsKt__ExceptionsKt",
                "addSuppressed",
                "(Ljava/lang/Throwable;Ljava/lang/Throwable;)V",
            ) => Some(Self::KotlinAddSuppressed(1)),
            // Wave 7: Pure Gson TypeToken immutable type wrapper
            (
                true,
                "com/google/gson/reflect/TypeToken",
                "get",
                "(Ljava/lang/Class;)Lcom/google/gson/reflect/TypeToken;"
                | "(Ljava/lang/reflect/Type;)Lcom/google/gson/reflect/TypeToken;",
            ) => Some(Self::TypeTokenOp(0)),
            (false, "com/google/gson/reflect/TypeToken", "getRawType", "()Ljava/lang/Class;") => {
                Some(Self::TypeTokenOp(1))
            }
            (
                false,
                "com/google/gson/reflect/TypeToken",
                "getType",
                "()Ljava/lang/reflect/Type;",
            ) => Some(Self::TypeTokenOp(2)),
            (
                true,
                "com/google/gson/reflect/TypeToken",
                "getParameterized",
                "(Ljava/lang/reflect/Type;[Ljava/lang/reflect/Type;)Lcom/google/gson/reflect/TypeToken;",
            ) => Some(Self::TypeTokenOp(3)),
            // Wave 7: Map.compute, ServiceLoader.forEach, LocalDate.getDayOfWeek
            (
                false,
                "java/util/Map"
                | "java/util/AbstractMap"
                | "java/util/HashMap"
                | "java/util/LinkedHashMap"
                | "java/util/TreeMap"
                | "java/util/EnumMap"
                | "java/util/IdentityHashMap"
                | "java/util/concurrent/ConcurrentHashMap"
                | "java/util/concurrent/ConcurrentMap",
                "compute",
                "(Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;",
            ) => Some(Self::MapCompute),
            (
                false,
                "java/util/ServiceLoader",
                "forEach",
                "(Ljava/util/function/Consumer;)V",
            ) => Some(Self::ServiceLoaderForEach),
            (false, "java/time/LocalDate", "getDayOfWeek", "()Ljava/time/DayOfWeek;") => {
                Some(Self::LocalDateDayOfWeek)
            }
            // Wave 8: pure Throwable wrapper unwrap, Stream.mapMulti, TemporalAmount, Month,
            // ChronoUnit, java/awt/Point, pure CRC32.
            (
                false,
                "java/lang/reflect/InvocationTargetException",
                "getTargetException",
                "()Ljava/lang/Throwable;",
            )
            | (
                false,
                "java/lang/reflect/UndeclaredThrowableException",
                "getUndeclaredThrowable",
                "()Ljava/lang/Throwable;",
            ) => Some(Self::InvocationTargetGetTarget),
            (
                false,
                "java/util/stream/Stream",
                "mapMulti",
                "(Ljava/util/function/BiConsumer;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamMapMulti),
            (
                false,
                "java/time/temporal/TemporalAmount" | "java/time/Duration" | "java/time/Period",
                "getUnits",
                "()Ljava/util/List;",
            ) => Some(Self::TemporalAmountOp(0)),
            (
                false,
                "java/time/temporal/TemporalAmount" | "java/time/Duration" | "java/time/Period",
                "get",
                "(Ljava/time/temporal/TemporalUnit;)J",
            ) => Some(Self::TemporalAmountOp(1)),
            (false, "java/time/Month", "getValue", "()I") => Some(Self::MonthChronoOp(0)),
            (false, "java/time/Month", "ordinal", "()I") => Some(Self::MonthChronoOp(12)),
            (false, "java/time/Month", "name" | "toString", "()Ljava/lang/String;") => {
                Some(Self::MonthChronoOp(1))
            }
            (true, "java/time/Month", "of", "(I)Ljava/time/Month;") => Some(Self::MonthChronoOp(2)),
            (true, "java/time/Month", "values", "()[Ljava/time/Month;") => {
                Some(Self::MonthChronoOp(3))
            }
            (true, "java/time/Month", "valueOf", "(Ljava/lang/String;)Ljava/time/Month;") => {
                Some(Self::MonthChronoOp(4))
            }
            (false, "java/time/temporal/ChronoUnit", "ordinal", "()I") => {
                Some(Self::MonthChronoOp(5))
            }
            (
                false,
                "java/time/temporal/ChronoUnit",
                "name" | "toString",
                "()Ljava/lang/String;",
            ) => Some(Self::MonthChronoOp(6)),
            (
                false,
                "java/time/temporal/ChronoUnit" | "java/time/temporal/TemporalUnit",
                "getDuration",
                "()Ljava/time/Duration;",
            ) => Some(Self::MonthChronoOp(7)),
            (
                true,
                "java/time/temporal/ChronoUnit",
                "values",
                "()[Ljava/time/temporal/ChronoUnit;",
            ) => Some(Self::MonthChronoOp(8)),
            (
                true,
                "java/time/temporal/ChronoUnit",
                "valueOf",
                "(Ljava/lang/String;)Ljava/time/temporal/ChronoUnit;",
            ) => Some(Self::MonthChronoOp(9)),
            (
                false,
                "java/time/temporal/ChronoUnit" | "java/time/temporal/TemporalUnit",
                "isDateBased",
                "()Z",
            ) => Some(Self::MonthChronoOp(10)),
            (
                false,
                "java/time/temporal/ChronoUnit" | "java/time/temporal/TemporalUnit",
                "isTimeBased",
                "()Z",
            ) => Some(Self::MonthChronoOp(11)),
            (false, "java/awt/Point", "getX", "()D") => Some(Self::PointOp(0)),
            (false, "java/awt/Point", "getY", "()D") => Some(Self::PointOp(1)),
            (false, "java/awt/Point", "move", "(II)V") => Some(Self::PointOp(2)),
            (false, "java/awt/Point", "translate", "(II)V") => Some(Self::PointOp(3)),
            (false, "java/awt/Point", "setLocation", "(II)V") => Some(Self::PointOp(4)),
            (false, "java/awt/Point", "setLocation", "(Ljava/awt/Point;)V") => {
                Some(Self::PointOp(5))
            }
            (false, "java/util/zip/CRC32" | "java/util/zip/Checksum", "update", "(I)V") => {
                Some(Self::Crc32Op(0))
            }
            (false, "java/util/zip/CRC32" | "java/util/zip/Checksum", "update", "([B)V") => {
                Some(Self::Crc32Op(1))
            }
            (false, "java/util/zip/CRC32" | "java/util/zip/Checksum", "update", "([BII)V") => {
                Some(Self::Crc32Op(2))
            }
            (false, "java/util/zip/CRC32" | "java/util/zip/Checksum", "getValue", "()J") => {
                Some(Self::Crc32Op(3))
            }
            (false, "java/util/zip/CRC32" | "java/util/zip/Checksum", "reset", "()V") => {
                Some(Self::Crc32Op(4))
            }
            // Step B: Collector.of (4/5-arg custom pure collector) & deterministic StampedLock.
            (
                true,
                "java/util/stream/Collector",
                "of",
                "(Ljava/util/function/Supplier;Ljava/util/function/BiConsumer;Ljava/util/function/BinaryOperator;[Ljava/util/stream/Collector$Characteristics;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorOf4),
            (
                true,
                "java/util/stream/Collector",
                "of",
                "(Ljava/util/function/Supplier;Ljava/util/function/BiConsumer;Ljava/util/function/BinaryOperator;Ljava/util/function/Function;[Ljava/util/stream/Collector$Characteristics;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorOf5),
            (false, "java/util/concurrent/locks/StampedLock", "tryOptimisticRead", "()J") => {
                Some(Self::StampedLockOp(0))
            }
            (false, "java/util/concurrent/locks/StampedLock", "validate", "(J)Z") => {
                Some(Self::StampedLockOp(1))
            }
            (
                false,
                "java/util/concurrent/locks/StampedLock",
                "readLock" | "readLockInterruptibly" | "tryReadLock",
                "()J",
            ) => Some(Self::StampedLockOp(2)),
            (
                false,
                "java/util/concurrent/locks/StampedLock",
                "writeLock" | "writeLockInterruptibly" | "tryWriteLock",
                "()J",
            ) => Some(Self::StampedLockOp(3)),
            (
                false,
                "java/util/concurrent/locks/StampedLock",
                "unlockRead" | "unlockWrite" | "unlock",
                "(J)V",
            ) => Some(Self::StampedLockOp(4)),
            (false, "java/util/concurrent/locks/StampedLock", "tryUnlockRead", "()Z") => {
                Some(Self::StampedLockOp(5))
            }
            (false, "java/util/concurrent/locks/StampedLock", "tryUnlockWrite", "()Z") => {
                Some(Self::StampedLockOp(6))
            }
            (false, "java/util/concurrent/locks/StampedLock", "isReadLocked", "()Z") => {
                Some(Self::StampedLockOp(7))
            }
            (false, "java/util/concurrent/locks/StampedLock", "isWriteLocked", "()Z") => {
                Some(Self::StampedLockOp(8))
            }
            (false, "java/util/concurrent/locks/StampedLock", "tryConvertToWriteLock", "(J)J") => {
                Some(Self::StampedLockOp(9))
            }
            (false, "java/util/concurrent/locks/StampedLock", "tryConvertToReadLock", "(J)J") => {
                Some(Self::StampedLockOp(10))
            }
            (
                false,
                "java/util/concurrent/locks/StampedLock",
                "tryConvertToOptimisticRead",
                "(J)J",
            ) => Some(Self::StampedLockOp(11)),
            (
                false,
                "java/util/concurrent/locks/StampedLock",
                "asReadLock" | "asWriteLock",
                "()Ljava/util/concurrent/locks/Lock;",
            ) => Some(Self::StampedLockOp(12)),
            (
                false,
                "java/util/concurrent/locks/StampedLock",
                "asReadWriteLock",
                "()Ljava/util/concurrent/locks/ReadWriteLock;",
            ) => Some(Self::StampedLockOp(13)),
            _ => None,
        }
    }
}
