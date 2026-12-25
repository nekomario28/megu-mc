// SPDX-License-Identifier: LGPL-3.0-or-later
//! Built-in JDK/Guava/Kotlin class hierarchy facts, the arena-constructible class set, and
//! the shaded-Guava canonicalisation every resolution path runs through.

use super::*;

/// Pure JDK supertype hierarchy for bounded hook-local collections,
/// `StringBuilder`, `Optional`, `Enum`, and standard `Throwable` subclasses.
pub(super) fn standard_jdk_supertypes(actual: &str) -> Option<&'static [&'static str]> {
    match actual {
        "com/google/common/cache/LoadingCache" => Some(&[
            "com/google/common/cache/Cache",
            "com/google/common/base/Function",
            "java/util/function/Function",
        ]),
        "com/google/common/collect/HashBiMap" | "com/google/common/collect/ImmutableBiMap" => Some(&[
            "com/google/common/collect/BiMap",
            "java/util/Map",
            "java/io/Serializable",
        ]),
        "com/google/common/collect/BiMap" => Some(&["java/util/Map"]),
        "java/util/concurrent/CompletableFuture" => Some(&[
            "java/util/concurrent/Future",
            "java/util/concurrent/CompletionStage",
        ]),
        "java/util/concurrent/locks/ReentrantLock" => Some(&[
            "java/util/concurrent/locks/Lock",
            "java/io/Serializable",
        ]),
        "java/util/concurrent/locks/ReentrantReadWriteLock" => Some(&[
            "java/util/concurrent/locks/ReadWriteLock",
            "java/io/Serializable",
        ]),
        "java/util/concurrent/locks/StampedLock" => Some(&["java/io/Serializable"]),
        "java/text/DecimalFormat" => Some(&[
            "java/text/NumberFormat",
            "java/text/Format",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/text/SimpleDateFormat" => Some(&[
            "java/text/DateFormat",
            "java/text/Format",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/Date" => Some(&[
            "java/lang/Comparable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/awt/Color" => Some(&["java/io/Serializable"]),
        "java/awt/Point" => Some(&["java/awt/geom/Point2D", "java/lang/Cloneable", "java/io/Serializable"]),
        "java/util/AbstractMap$SimpleEntry"
        | "java/util/AbstractMap$SimpleImmutableEntry" => Some(&[
            "java/util/Map$Entry",
            "java/io/Serializable",
        ]),
        "java/util/zip/CRC32" => Some(&["java/util/zip/Checksum"]),
        "java/time/Month" => Some(&[
            "java/lang/Enum",
            "java/lang/Comparable",
            "java/time/temporal/TemporalAccessor",
            "java/time/temporal/TemporalAdjuster",
            "java/io/Serializable",
        ]),
        "java/time/temporal/ChronoUnit" => Some(&[
            "java/lang/Enum",
            "java/lang/Comparable",
            "java/time/temporal/TemporalUnit",
            "java/io/Serializable",
        ]),
        "java/lang/reflect/InvocationTargetException" => Some(&[
            "java/lang/ReflectiveOperationException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/lang/reflect/UndeclaredThrowableException" => Some(&[
            "java/lang/RuntimeException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/nio/channels/ClosedChannelException"
        | "java/io/InterruptedIOException"
        | "java/io/CharConversionException"
        | "java/io/SyncFailedException"
        | "java/nio/charset/CharacterCodingException"
        | "java/net/MalformedURLException"
        | "java/net/SocketException"
        | "java/net/UnknownHostException" => Some(&[
            "java/io/IOException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/nio/channels/AsynchronousCloseException" => Some(&[
            "java/nio/channels/ClosedChannelException",
            "java/io/IOException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/nio/channels/ClosedByInterruptException" => Some(&[
            "java/nio/channels/AsynchronousCloseException",
            "java/nio/channels/ClosedChannelException",
            "java/io/IOException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/nio/charset/MalformedInputException"
        | "java/nio/charset/UnmappableCharacterException" => Some(&[
            "java/nio/charset/CharacterCodingException",
            "java/io/IOException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/net/SocketTimeoutException" => Some(&[
            "java/io/InterruptedIOException",
            "java/io/IOException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/net/ConnectException" => Some(&[
            "java/net/SocketException",
            "java/io/IOException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/sql/SQLException" => Some(&[
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/lang/Iterable",
            "java/io/Serializable",
        ]),
        "java/sql/SQLFeatureNotSupportedException" => Some(&[
            "java/sql/SQLNonTransientException",
            "java/sql/SQLException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/lang/Iterable",
            "java/io/Serializable",
        ]),
        "java/lang/OutOfMemoryError"
        | "java/lang/StackOverflowError" => Some(&[
            "java/lang/VirtualMachineError",
            "java/lang/Error",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/lang/NoClassDefFoundError"
        | "java/lang/ExceptionInInitializerError"
        | "java/lang/UnsatisfiedLinkError"
        | "java/lang/NoSuchFieldError"
        | "java/lang/ClassFormatError"
        | "java/lang/VerifyError"
        | "java/lang/BootstrapMethodError" => Some(&[
            "java/lang/LinkageError",
            "java/lang/Error",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/lang/LinkageError"
        | "java/lang/VirtualMachineError" => Some(&[
            "java/lang/Error",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/nio/file/Path" => Some(&["java/lang/Comparable", "java/lang/Iterable"]),
        "java/text/BreakIterator" => Some(&["java/lang/Cloneable"]),
        "java/lang/ArrayIndexOutOfBoundsException"
        | "java/lang/StringIndexOutOfBoundsException" => Some(&[
            "java/lang/IndexOutOfBoundsException",
            "java/lang/RuntimeException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/util/ConcurrentModificationException"
        | "java/lang/NegativeArraySizeException"
        | "java/lang/ArrayStoreException"
        | "java/lang/IllegalMonitorStateException"
        | "java/lang/SecurityException" => Some(&[
            "java/lang/RuntimeException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/util/stream/LongStream" | "java/util/stream/DoubleStream" => Some(&[
            "java/util/stream/BaseStream",
            "java/lang/AutoCloseable",
        ]),
        "java/util/ServiceLoader" => Some(&["java/lang/Iterable"]),
        "java/util/ArrayList" => Some(&[
            "java/util/AbstractList",
            "java/util/AbstractCollection",
            "java/util/List",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/util/RandomAccess",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/LinkedList" => Some(&[
            "java/util/AbstractSequentialList",
            "java/util/AbstractList",
            "java/util/AbstractCollection",
            "java/util/List",
            "java/util/Deque",
            "java/util/Queue",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/List" => Some(&["java/util/Collection", "java/lang/Iterable"]),
        "java/util/HashSet" => Some(&[
            "java/util/AbstractSet",
            "java/util/AbstractCollection",
            "java/util/Set",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/LinkedHashSet" => Some(&[
            "java/util/HashSet",
            "java/util/AbstractSet",
            "java/util/AbstractCollection",
            "java/util/Set",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/Set" => Some(&["java/util/Collection", "java/lang/Iterable"]),
        "java/util/Collection" => Some(&["java/lang/Iterable"]),
        "java/util/HashMap" => Some(&[
            "java/util/AbstractMap",
            "java/util/Map",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/LinkedHashMap" => Some(&[
            "java/util/HashMap",
            "java/util/AbstractMap",
            "java/util/Map",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/lang/StringBuilder" | "java/lang/StringBuffer" => Some(&[
            "java/lang/CharSequence",
            "java/lang/Appendable",
            "java/lang/Comparable",
            "java/io/Serializable",
        ]),
        "java/io/IOException" => Some(&[
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/io/EOFException"
        | "java/io/UTFDataFormatException"
        | "java/io/FileNotFoundException"
        | "java/io/UnsupportedEncodingException" => Some(&[
            "java/io/IOException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/io/UncheckedIOException"
        | "io/netty/handler/codec/CodecException"
        | "io/netty/handler/codec/DecoderException"
        | "io/netty/handler/codec/EncoderException" => Some(&[
            "io/netty/handler/codec/CodecException",
            "java/lang/RuntimeException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/io/ByteArrayInputStream"
        | "java/io/BufferedInputStream"
        | "java/io/DataInputStream"
        | "java/io/FilterInputStream" => Some(&[
            "java/io/FilterInputStream",
            "java/io/InputStream",
            "java/io/Closeable",
            "java/lang/AutoCloseable",
        ]),
        "java/io/ByteArrayOutputStream"
        | "java/io/BufferedOutputStream"
        | "java/io/DataOutputStream"
        | "java/io/FilterOutputStream"
        | "java/io/PrintStream" => Some(&[
            "java/io/FilterOutputStream",
            "java/io/OutputStream",
            "java/io/Closeable",
            "java/io/Flushable",
            "java/lang/AutoCloseable",
            "java/lang/Appendable",
        ]),
        "java/io/StringReader" | "java/io/BufferedReader" | "java/io/InputStreamReader" => Some(&[
            "java/io/Reader",
            "java/io/Closeable",
            "java/lang/AutoCloseable",
            "java/lang/Readable",
        ]),
        "java/io/StringWriter"
        | "java/io/BufferedWriter"
        | "java/io/OutputStreamWriter"
        | "java/io/PrintWriter" => Some(&[
            "java/io/Writer",
            "java/io/Closeable",
            "java/io/Flushable",
            "java/lang/AutoCloseable",
            "java/lang/Appendable",
        ]),
        "java/util/GregorianCalendar" => Some(&[
            "java/util/Calendar",
            "java/io/Serializable",
            "java/lang/Cloneable",
            "java/lang/Comparable",
        ]),
        "java/lang/Enum" => Some(&["java/lang/Comparable", "java/io/Serializable"]),
        "java/lang/Throwable" => Some(&["java/io/Serializable"]),
        "java/lang/Exception" => Some(&["java/lang/Throwable", "java/io/Serializable"]),
        "java/lang/RuntimeException" => Some(&[
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/lang/IllegalArgumentException"
        | "java/lang/IllegalStateException"
        | "java/lang/NullPointerException"
        | "java/lang/UnsupportedOperationException"
        | "java/lang/IndexOutOfBoundsException"
        | "java/lang/ArithmeticException"
        | "java/lang/ClassCastException"
        | "java/lang/MatchException"
        | "java/util/NoSuchElementException" => Some(&[
            "java/lang/RuntimeException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/lang/NumberFormatException" | "java/util/regex/PatternSyntaxException" => Some(&[
            "java/lang/IllegalArgumentException",
            "java/lang/RuntimeException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/net/URISyntaxException"
        | "java/util/concurrent/ExecutionException"
        | "java/util/concurrent/TimeoutException" => Some(&[
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/util/concurrent/CancellationException"
        | "java/util/concurrent/CompletionException"
        | "java/util/concurrent/RejectedExecutionException"
        | "java/util/MissingResourceException" => Some(&[
            "java/lang/RuntimeException",
            "java/lang/Exception",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/net/URI" => Some(&["java/lang/Comparable", "java/io/Serializable"]),
        "com/google/common/util/concurrent/AtomicDouble" => {
            Some(&["java/lang/Number", "java/io/Serializable"])
        }
        "java/util/ServiceLoader$Provider" => Some(&["java/util/function/Supplier"]),
        "java/lang/Error" => Some(&["java/lang/Throwable", "java/io/Serializable"]),
        "java/lang/AssertionError" => Some(&[
            "java/lang/Error",
            "java/lang/Throwable",
            "java/io/Serializable",
        ]),
        "java/util/EnumSet" => Some(&[
            "java/util/AbstractSet",
            "java/util/AbstractCollection",
            "java/util/Set",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/stream/Stream" | "java/util/stream/IntStream" => {
            Some(&["java/util/stream/BaseStream", "java/lang/AutoCloseable"])
        }
        "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable" => Some(&[
            "org/spongepowered/asm/mixin/injection/callback/CallbackInfo",
            "org/spongepowered/asm/mixin/injection/callback/Cancellable",
        ]),
        "org/spongepowered/asm/mixin/injection/callback/CallbackInfo" => {
            Some(&["org/spongepowered/asm/mixin/injection/callback/Cancellable"])
        }
        "com/mojang/serialization/codecs/PrimitiveCodec" => Some(&[
            "com/mojang/serialization/Codec",
            "com/mojang/serialization/Encoder",
            "com/mojang/serialization/Decoder",
        ]),
        "com/mojang/serialization/Codec" => Some(&[
            "com/mojang/serialization/Encoder",
            "com/mojang/serialization/Decoder",
        ]),
        "com/mojang/serialization/MapCodec" => Some(&[
            "com/mojang/serialization/MapEncoder",
            "com/mojang/serialization/MapDecoder",
            "com/mojang/serialization/Keyable",
        ]),
        "com/mojang/serialization/codecs/RecordCodecBuilder" => {
            Some(&["com/mojang/datafixers/kinds/App"])
        }
        "com/mojang/serialization/codecs/RecordCodecBuilder$Instance" => {
            Some(&["com/mojang/datafixers/kinds/Applicative"])
        }
        "java/util/TreeSet" | "java/util/concurrent/CopyOnWriteArraySet" => Some(&[
            "java/util/NavigableSet",
            "java/util/SortedSet",
            "java/util/AbstractSet",
            "java/util/AbstractCollection",
            "java/util/Set",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/TreeMap"
        | "java/util/EnumMap"
        | "java/util/IdentityHashMap"
        | "java/util/WeakHashMap"
        | "java/util/Hashtable"
        | "java/util/Properties"
        | "java/util/concurrent/ConcurrentHashMap"
        | "java/util/concurrent/ConcurrentSkipListMap" => Some(&[
            "java/util/NavigableMap",
            "java/util/SortedMap",
            "java/util/concurrent/ConcurrentMap",
            "java/util/AbstractMap",
            "java/util/Map",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/concurrent/ConcurrentSkipListSet"
        | "java/util/concurrent/ConcurrentHashMap$KeySetView" => Some(&[
            "java/util/NavigableSet",
            "java/util/SortedSet",
            "java/util/AbstractSet",
            "java/util/Set",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/lang/ref/WeakReference" | "java/lang/ref/SoftReference" => {
            Some(&["java/lang/ref/Reference"])
        }
        "java/util/ArrayDeque"
        | "java/util/PriorityQueue"
        | "java/util/concurrent/ConcurrentLinkedQueue"
        | "java/util/concurrent/ConcurrentLinkedDeque" => Some(&[
            "java/util/Deque",
            "java/util/Queue",
            "java/util/AbstractCollection",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/concurrent/CopyOnWriteArrayList" => Some(&[
            "java/util/List",
            "java/util/RandomAccess",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ]),
        "java/util/concurrent/atomic/AtomicInteger" | "java/util/concurrent/atomic/AtomicLong" => {
            Some(&["java/lang/Number", "java/io/Serializable"])
        }
        "java/util/concurrent/atomic/AtomicBoolean"
        | "java/util/concurrent/atomic/AtomicReference"
        | "java/util/BitSet"
        | "java/util/UUID"
        | "java/util/regex/Pattern" => Some(&["java/io/Serializable", "java/lang/Comparable"]),
        "java/nio/ByteBuffer" => Some(&["java/nio/Buffer", "java/lang/Comparable"]),
        "java/math/BigInteger" | "java/math/BigDecimal" => Some(&[
            "java/lang/Number",
            "java/lang/Comparable",
            "java/io/Serializable",
        ]),
        _ => None,
    }
}

/// Pure, bounded JDK classes constructible inside a hook-local [`HookArena`].
/// Every instance is strictly local to the hook, bounded by [`MAX_ARENA_OBJECTS`]
/// / [`MAX_ARENA_ARRAY_LEN`] / [`MAX_STRING_LEN`], and never escapes into host state.
pub fn builtin_arena_constructible(class: &str, descriptor: Option<&str>) -> bool {
    let ctors: &[&str] = match class {
        "java/lang/Object" => &["()V"],
        "java/lang/ThreadLocal" => &["()V"],
        "java/lang/ref/WeakReference" | "java/lang/ref/SoftReference" => &["(Ljava/lang/Object;)V"],
        "java/util/ArrayList" => &["()V", "(I)V", "(Ljava/util/Collection;)V"],
        "java/util/Vector" => &["()V", "(I)V", "(II)V", "(Ljava/util/Collection;)V"],
        "java/util/Stack" => &["()V"],
        "com/google/gson/JsonParser" => &["()V"],
        "java/util/LinkedList" | "java/util/concurrent/CopyOnWriteArrayList" => {
            &["()V", "(Ljava/util/Collection;)V", "([Ljava/lang/Object;)V"]
        }
        "java/util/ArrayDeque"
        | "java/util/PriorityQueue"
        | "java/util/concurrent/ConcurrentLinkedQueue"
        | "java/util/concurrent/ConcurrentLinkedDeque" => &[
            "()V",
            "(I)V",
            "(Ljava/util/Collection;)V",
            "(Ljava/util/Comparator;)V",
            "(ILjava/util/Comparator;)V",
        ],
        "java/util/HashMap"
        | "java/util/IdentityHashMap"
        | "java/util/WeakHashMap"
        | "java/util/Hashtable"
        | "java/util/concurrent/ConcurrentHashMap" => {
            &["()V", "(I)V", "(IF)V", "(IFI)V", "(Ljava/util/Map;)V"]
        }
        "java/util/LinkedHashMap" => &[
            "()V",
            "(I)V",
            "(IF)V",
            "(IFZ)V",
            "(IFI)V",
            "(Ljava/util/Map;)V",
        ],
        "java/util/Properties" => &["()V", "(I)V", "(Ljava/util/Properties;)V"],
        "java/util/TreeMap" | "java/util/concurrent/ConcurrentSkipListMap" => &[
            "()V",
            "(Ljava/util/Comparator;)V",
            "(Ljava/util/Map;)V",
            "(Ljava/util/SortedMap;)V",
        ],
        "java/util/EnumMap" => &["(Ljava/lang/Class;)V", "(Ljava/util/Map;)V", "(Ljava/util/EnumMap;)V"],
        "java/util/HashSet"
        | "java/util/LinkedHashSet"
        | "java/util/concurrent/CopyOnWriteArraySet" => {
            &["()V", "(I)V", "(IF)V", "(Ljava/util/Collection;)V"]
        }
        "java/util/TreeSet" | "java/util/concurrent/ConcurrentSkipListSet" => &[
            "()V",
            "(Ljava/util/Comparator;)V",
            "(Ljava/util/Collection;)V",
            "(Ljava/util/SortedSet;)V",
        ],
        "java/lang/String" => &[
            "()V",
            "(Ljava/lang/String;)V",
            "([C)V",
            "([CII)V",
            "([III)V",
            "([B)V",
            "([BII)V",
            "([BLjava/lang/String;)V",
            "([BIILjava/lang/String;)V",
            "([BLjava/nio/charset/Charset;)V",
            "([BIILjava/nio/charset/Charset;)V",
            "(Ljava/lang/StringBuilder;)V",
            "(Ljava/lang/StringBuffer;)V",
        ],
        "java/util/UUID" => &["(JJ)V"],
        "java/util/BitSet" => &["()V", "(I)V"],
        "java/util/StringJoiner" => &[
            "(Ljava/lang/CharSequence;)V",
            "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;Ljava/lang/CharSequence;)V",
        ],
        "java/util/concurrent/atomic/AtomicInteger" => &["()V", "(I)V"],
        "java/util/concurrent/atomic/AtomicLong" => &["()V", "(J)V"],
        "java/util/concurrent/atomic/AtomicBoolean" => &["()V", "(Z)V"],
        "java/util/concurrent/atomic/AtomicReference" => &["()V", "(Ljava/lang/Object;)V"],
        "java/util/concurrent/atomic/LongAdder" => &["()V"],
        "java/util/concurrent/atomic/DoubleAdder" => &["()V"],
        "com/google/gson/reflect/TypeToken" => &["()V"],
        "java/math/BigInteger" => &["(Ljava/lang/String;)V", "(Ljava/lang/String;I)V", "([B)V"],
        "java/math/BigDecimal" => &[
            "(Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/math/MathContext;)V",
            "([C)V",
            "([CII)V",
            "(Ljava/math/BigInteger;)V",
            "(D)V",
            "(I)V",
            "(J)V",
        ],
        "java/math/MathContext" => &[
            "(I)V",
            "(ILjava/math/RoundingMode;)V",
            "(Ljava/lang/String;)V",
        ],
        "java/util/Observable" => &["()V"],
        "java/io/ByteArrayOutputStream" => &["()V", "(I)V"],
        "java/io/ByteArrayInputStream" => &["([B)V", "([BII)V"],
        "java/io/DataInputStream" => &["(Ljava/io/InputStream;)V"],
        "java/io/DataOutputStream" => &["(Ljava/io/OutputStream;)V"],
        "java/io/StringWriter" => &["()V", "(I)V"],
        "java/io/StringReader" => &["(Ljava/lang/String;)V"],
        "java/io/BufferedReader" => &["(Ljava/io/Reader;)V", "(Ljava/io/Reader;I)V"],
        "java/io/BufferedWriter" => &["(Ljava/io/Writer;)V", "(Ljava/io/Writer;I)V"],
        "java/io/InputStreamReader" => &[
            "(Ljava/io/InputStream;)V",
            "(Ljava/io/InputStream;Ljava/lang/String;)V",
            "(Ljava/io/InputStream;Ljava/nio/charset/Charset;)V",
            "(Ljava/io/InputStream;Ljava/nio/charset/CharsetDecoder;)V",
        ],
        "java/io/OutputStreamWriter" => &[
            "(Ljava/io/OutputStream;)V",
            "(Ljava/io/OutputStream;Ljava/lang/String;)V",
            "(Ljava/io/OutputStream;Ljava/nio/charset/Charset;)V",
            "(Ljava/io/OutputStream;Ljava/nio/charset/CharsetEncoder;)V",
        ],
        "java/io/BufferedInputStream" => &["(Ljava/io/InputStream;)V", "(Ljava/io/InputStream;I)V"],
        "java/io/BufferedOutputStream" => {
            &["(Ljava/io/OutputStream;)V", "(Ljava/io/OutputStream;I)V"]
        }
        // Only Writer/OutputStream constructors are permitted (NEVER File or String path!).
        "java/io/PrintWriter" => &[
            "(Ljava/io/Writer;)V",
            "(Ljava/io/Writer;Z)V",
            "(Ljava/io/OutputStream;)V",
            "(Ljava/io/OutputStream;Z)V",
            "(Ljava/io/OutputStream;ZLjava/nio/charset/Charset;)V",
        ],
        "java/io/PrintStream" => &[
            "(Ljava/io/OutputStream;)V",
            "(Ljava/io/OutputStream;Z)V",
            "(Ljava/io/OutputStream;ZLjava/lang/String;)V",
            "(Ljava/io/OutputStream;ZLjava/nio/charset/Charset;)V",
        ],
        "java/io/IOException"
        | "java/io/EOFException"
        | "java/io/UTFDataFormatException"
        | "java/io/FileNotFoundException"
        | "java/io/UnsupportedEncodingException"
        | "io/netty/handler/codec/DecoderException"
        | "io/netty/handler/codec/EncoderException"
        | "io/netty/handler/codec/CodecException" => &[
            "()V",
            "(Ljava/lang/String;)V",
            "(Ljava/lang/Throwable;)V",
            "(Ljava/lang/String;Ljava/lang/Throwable;)V",
        ],
        "java/io/UncheckedIOException" => &[
            "(Ljava/io/IOException;)V",
            "(Ljava/lang/String;Ljava/io/IOException;)V",
        ],
        "oshi/util/tuples/Pair" => &["(Ljava/lang/Object;Ljava/lang/Object;)V"],
        "oshi/util/tuples/Triplet" => {
            &["(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V"]
        }
        "oshi/util/tuples/Quartet" => {
            &["(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V"]
        }
        "oshi/util/tuples/Quintet" => {
            &["(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)V"]
        }
        "java/util/GregorianCalendar" => &[
            "()V",
            "(Ljava/util/TimeZone;)V",
            "(Ljava/util/Locale;)V",
            "(Ljava/util/TimeZone;Ljava/util/Locale;)V",
            "(III)V",
            "(IIIII)V",
            "(IIIIII)V",
        ],
        "com/mojang/authlib/GameProfile" => &["(Ljava/util/UUID;Ljava/lang/String;)V"],
        "java/lang/StringBuilder" | "java/lang/StringBuffer" => &[
            "()V",
            "(I)V",
            "(Ljava/lang/String;)V",
            "(Ljava/lang/CharSequence;)V",
        ],
        "java/lang/Throwable"
        | "java/lang/Exception"
        | "java/lang/RuntimeException" => &[
            "()V",
            "(Ljava/lang/String;)V",
            "(Ljava/lang/Throwable;)V",
            "(Ljava/lang/String;Ljava/lang/Throwable;)V",
            "(Ljava/lang/String;Ljava/lang/Throwable;ZZ)V",
        ],
        "java/lang/IllegalArgumentException"
        | "java/lang/IllegalStateException"
        | "java/lang/NullPointerException"
        | "java/lang/UnsupportedOperationException"
        | "java/lang/IndexOutOfBoundsException"
        | "java/lang/ArrayIndexOutOfBoundsException"
        | "java/lang/StringIndexOutOfBoundsException"
        | "java/lang/ArithmeticException"
        | "java/lang/ClassCastException"
        | "java/lang/NumberFormatException"
        | "java/lang/NegativeArraySizeException"
        | "java/lang/ArrayStoreException"
        | "java/lang/IllegalMonitorStateException"
        | "java/lang/SecurityException"
        | "java/lang/MatchException"
        | "java/lang/Error"
        | "java/lang/IllegalAccessError"
        | "java/lang/NoSuchMethodError"
        | "java/lang/AbstractMethodError"
        | "java/lang/IncompatibleClassChangeError"
        | "java/util/ConcurrentModificationException"
        | "java/util/NoSuchElementException"
        | "java/lang/reflect/InvocationTargetException"
        | "java/lang/reflect/UndeclaredThrowableException"
        | "java/nio/channels/ClosedChannelException"
        | "java/nio/channels/ClosedByInterruptException"
        | "java/nio/channels/AsynchronousCloseException"
        | "java/io/InterruptedIOException"
        | "java/io/CharConversionException"
        | "java/io/SyncFailedException"
        | "java/nio/charset/CharacterCodingException"
        | "java/nio/charset/MalformedInputException"
        | "java/nio/charset/UnmappableCharacterException"
        | "java/net/MalformedURLException"
        | "java/net/SocketTimeoutException"
        | "java/net/SocketException"
        | "java/net/ConnectException"
        | "java/net/UnknownHostException"
        | "java/lang/OutOfMemoryError"
        | "java/lang/StackOverflowError"
        | "java/lang/NoClassDefFoundError"
        | "java/lang/ExceptionInInitializerError"
        | "java/lang/LinkageError"
        | "java/lang/VirtualMachineError"
        | "java/lang/UnsatisfiedLinkError"
        | "java/lang/NoSuchFieldError"
        | "java/lang/ClassFormatError"
        | "java/lang/VerifyError"
        | "java/lang/BootstrapMethodError" => &[
            "()V",
            "(I)V",
            "(Ljava/lang/String;)V",
            "(Ljava/lang/Throwable;)V",
            "(Ljava/lang/String;Ljava/lang/Throwable;)V",
            "(Ljava/lang/Throwable;Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/lang/Throwable;ZZ)V",
        ],
        "java/sql/SQLException" | "java/sql/SQLFeatureNotSupportedException" => &[
            "()V",
            "(Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/lang/String;I)V",
            "(Ljava/lang/Throwable;)V",
            "(Ljava/lang/String;Ljava/lang/Throwable;)V",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/Throwable;)V",
            "(Ljava/lang/String;Ljava/lang/String;ILjava/lang/Throwable;)V",
        ],
        "java/util/AbstractMap$SimpleEntry"
        | "java/util/AbstractMap$SimpleImmutableEntry" => &[
            "(Ljava/lang/Object;Ljava/lang/Object;)V",
            "(Ljava/util/Map$Entry;)V",
        ],
        "java/awt/Point" => &["()V", "(II)V", "(Ljava/awt/Point;)V"],
        "java/util/zip/CRC32" => &["()V"],
        "java/util/Locale" => &[
            "(Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
        ],
        "java/lang/AssertionError" => &[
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
        ],
        "org/spongepowered/asm/mixin/injection/callback/CallbackInfo" => {
            &["(Ljava/lang/String;Z)V"]
        }
        "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable" => &[
            "(Ljava/lang/String;Z)V",
            "(Ljava/lang/String;ZLjava/lang/Object;)V",
        ],
        "com/google/gson/GsonBuilder" | "com/google/gson/Gson" => &["()V"],
        "java/util/concurrent/CompletableFuture" => &["()V"],
        "java/util/concurrent/locks/ReentrantLock"
        | "java/util/concurrent/locks/ReentrantReadWriteLock" => &["()V", "(Z)V"],
        "java/util/concurrent/locks/StampedLock" => &["()V"],
        "java/awt/Color" => &[
            "(I)V",
            "(IZ)V",
            "(III)V",
            "(IIII)V",
            "(FFF)V",
            "(FFFF)V",
        ],
        "java/text/DecimalFormat" => &[
            "()V",
            "(Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/text/DecimalFormatSymbols;)V",
        ],
        "java/text/SimpleDateFormat" => &[
            "()V",
            "(Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/util/Locale;)V",
        ],
        "java/util/Date" => &["()V", "(J)V"],
        "java/lang/ClassNotFoundException" | "java/lang/IllegalAccessException" => &[
            "()V",
            "(Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/lang/Throwable;)V",
        ],
        "java/net/URI" => &[
            "(Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ILjava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
        ],
        "java/net/URISyntaxException" => &[
            "(Ljava/lang/String;Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/lang/String;I)V",
        ],
        "com/google/common/util/concurrent/AtomicDouble" => &["()V", "(D)V"],
        "java/util/regex/PatternSyntaxException" => &["(Ljava/lang/String;Ljava/lang/String;I)V"],
        "java/util/concurrent/ExecutionException"
        | "java/util/concurrent/TimeoutException"
        | "java/util/concurrent/CancellationException"
        | "java/util/concurrent/CompletionException"
        | "java/util/concurrent/RejectedExecutionException" => &[
            "()V",
            "(Ljava/lang/String;)V",
            "(Ljava/lang/Throwable;)V",
            "(Ljava/lang/String;Ljava/lang/Throwable;)V",
        ],
        "java/util/MissingResourceException" => {
            &["(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V"]
        }
        "java/text/MessageFormat" => &[
            "(Ljava/lang/String;)V",
            "(Ljava/lang/String;Ljava/util/Locale;)V",
        ],
        "io/netty/util/concurrent/FastThreadLocal" => &["()V"],
        "com/google/common/collect/ImmutableList$Builder"
        | "com/google/common/collect/ImmutableSet$Builder"
        | "com/google/common/collect/ImmutableMap$Builder"
        | "com/google/common/collect/ImmutableBiMap$Builder" => &["()V", "(I)V"],
        "com/google/common/collect/ImmutableSortedSet$Builder"
        | "com/google/common/collect/ImmutableSortedMap$Builder" => &["(Ljava/util/Comparator;)V"],
        _ => return false,
    };
    match descriptor {
        Some(desc) => ctors.contains(&desc),
        None => true,
    }
}

/// Canonicalize SpongePowered-shaded Guava (`org/spongepowered/include/com/google/common/*`)
/// and MixinExtras-shaded Apache Commons `ArrayUtils` without opening `org/spongepowered/asm/*`.
pub(super) fn canonicalize_shaded_guava(class: &str) -> &str {
    if class == "com/llamalad7/mixinextras/lib/apache/commons/ArrayUtils" {
        return "org/apache/commons/lang3/ArrayUtils";
    }
    class
        .strip_prefix("org/spongepowered/include/")
        .filter(|rest| rest.starts_with("com/google/common/"))
        .unwrap_or(class)
}

pub(super) fn canonicalize_shaded_guava_descriptor(descriptor: &str) -> Cow<'_, str> {
    if descriptor.contains("Lorg/spongepowered/include/com/google/common/") {
        Cow::Owned(descriptor.replace(
            "Lorg/spongepowered/include/com/google/common/",
            "Lcom/google/common/",
        ))
    } else {
        Cow::Borrowed(descriptor)
    }
}

/// `true` when `class` may be allocated into a hook-local arena value object,
/// i.e. the loaded surface (or a bounded pure JDK collection/exception class)
/// carries an `<init>` for it. This is the data half of the `new` gate; the
/// class must additionally not be a forbidden family.
pub fn arena_constructible(class: &str, descriptor: Option<&str>) -> bool {
    let canon = canonicalize_shaded_guava(class);
    let canon_desc = descriptor.map(canonicalize_shaded_guava_descriptor);
    let desc_ref = canon_desc.as_deref();
    builtin_arena_constructible(canon, desc_ref)
        || shim_surface().arena_constructible(canon, desc_ref)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SurfaceResolution {
    Kind(HostCallKind),
    SignatureMismatch,
    Unknown,
}

/// Resolve one event accessor against the loaded surface plus the declared
/// gap rows.
pub(super) fn resolve_surface_event_accessor(class: &str, name: &str, descriptor: &str) -> SurfaceResolution {
    let mut name_matched = false;
    for (gap_class, gap_name, gap_descriptor, kind) in SURFACE_GAP_EVENT_ROWS {
        if *gap_class != class || *gap_name != name {
            continue;
        }
        name_matched = true;
        if *gap_descriptor == descriptor {
            return SurfaceResolution::Kind(*kind);
        }
    }
    let surface = shim_surface();
    if let Some(row) = surface.class(class) {
        if !is_loader_event_class(class) {
            return if name_matched {
                SurfaceResolution::SignatureMismatch
            } else {
                SurfaceResolution::Unknown
            };
        }
        for entry in &row.methods {
            let Some((entry_name, entry_descriptor)) = split_method_entry(entry) else {
                continue;
            };
            if entry_name != name {
                continue;
            }
            name_matched = true;
            if entry_descriptor != descriptor {
                continue;
            }
            if let Some(kind) = event_accessor_kind(name, descriptor) {
                return SurfaceResolution::Kind(kind);
            }
        }
    }
    if name_matched {
        SurfaceResolution::SignatureMismatch
    } else {
        SurfaceResolution::Unknown
    }
}
