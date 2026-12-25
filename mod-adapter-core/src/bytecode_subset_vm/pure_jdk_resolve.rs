// SPDX-License-Identifier: LGPL-3.0-or-later
//! `PureJdkOp` resolution: the canonicalising match that maps a symbolic call site onto a
//! pure-JDK intrinsic family, rejecting everything outside the allowlisted surface.

use super::*;

impl PureJdkOp {
    pub(super) fn resolve(opcode: u8, class: &str, name: &str, descriptor: &str) -> Option<Self> {
        // Canonicalize SpongePowered-shaded Guava & MixinExtras-shaded ArrayUtils
        // (both owner and descriptor) without ever opening `org/spongepowered/asm/*`.
        let class = canonicalize_shaded_guava(class);
        let canon_desc = canonicalize_shaded_guava_descriptor(descriptor);
        let descriptor = canon_desc.as_ref();
        let is_static = opcode == 0xB8;
        let is_collection_owner = matches!(
            class,
            "java/util/AbstractCollection"
                | "java/util/AbstractList"
                | "java/util/AbstractSequentialList"
                | "java/util/AbstractSet"
                | "java/util/AbstractQueue"
                | "java/util/List"
                | "java/util/ArrayList"
                | "java/util/LinkedList"
                | "java/util/Vector"
                | "java/util/Stack"
                | "java/util/concurrent/CopyOnWriteArrayList"
                | "java/util/Set"
                | "java/util/SortedSet"
                | "java/util/NavigableSet"
                | "java/util/HashSet"
                | "java/util/LinkedHashSet"
                | "java/util/TreeSet"
                | "java/util/EnumSet"
                | "java/util/concurrent/CopyOnWriteArraySet"
                | "java/util/concurrent/ConcurrentSkipListSet"
                | "java/util/concurrent/ConcurrentHashMap$KeySetView"
                | "java/util/Queue"
                | "java/util/Deque"
                | "java/util/ArrayDeque"
                | "java/util/PriorityQueue"
                | "java/util/concurrent/ConcurrentLinkedQueue"
                | "java/util/concurrent/ConcurrentLinkedDeque"
                | "java/util/Collection"
                | "java/lang/Iterable"
        );
        let is_list_owner = matches!(
            class,
            "java/util/AbstractList"
                | "java/util/AbstractSequentialList"
                | "java/util/List"
                | "java/util/ArrayList"
                | "java/util/LinkedList"
                | "java/util/Vector"
                | "java/util/Stack"
                | "java/util/concurrent/CopyOnWriteArrayList"
        );
        let is_map_owner = matches!(
            class,
            "java/util/AbstractMap"
                | "java/util/Map"
                | "java/util/SortedMap"
                | "java/util/NavigableMap"
                | "java/util/HashMap"
                | "java/util/LinkedHashMap"
                | "java/util/TreeMap"
                | "java/util/EnumMap"
                | "java/util/IdentityHashMap"
                | "java/util/WeakHashMap"
                | "java/util/Hashtable"
                | "java/util/Properties"
                | "java/util/concurrent/ConcurrentMap"
                | "java/util/concurrent/ConcurrentHashMap"
                | "java/util/concurrent/ConcurrentSkipListMap"
                | "com/google/common/collect/BiMap"
                | "com/google/common/collect/HashBiMap"
                | "com/google/common/collect/ImmutableBiMap"
        );
        let is_throwable_owner = matches!(
            class,
            "java/lang/Throwable"
                | "java/lang/Exception"
                | "java/lang/RuntimeException"
                | "java/lang/IllegalArgumentException"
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
                | "java/util/ConcurrentModificationException"
                | "java/util/NoSuchElementException"
                | "java/lang/Error"
                | "java/lang/AssertionError"
                | "java/lang/IllegalAccessError"
                | "java/lang/NoSuchMethodError"
                | "java/lang/AbstractMethodError"
                | "java/lang/IncompatibleClassChangeError"
                | "java/io/IOException"
                | "java/io/EOFException"
                | "java/io/UTFDataFormatException"
                | "java/io/UncheckedIOException"
                | "java/io/FileNotFoundException"
                | "java/io/UnsupportedEncodingException"
                | "io/netty/handler/codec/CodecException"
                | "io/netty/handler/codec/DecoderException"
                | "io/netty/handler/codec/EncoderException"
                | "java/net/URISyntaxException"
                | "java/util/regex/PatternSyntaxException"
                | "java/util/MissingResourceException"
                | "java/util/concurrent/ExecutionException"
                | "java/util/concurrent/TimeoutException"
                | "java/util/concurrent/CancellationException"
                | "java/util/concurrent/CompletionException"
                | "java/util/concurrent/RejectedExecutionException"
        );
        if !is_static && is_collection_owner {
            match (name, descriptor) {
                ("add", "(Ljava/lang/Object;)Z") => return Some(Self::CollectionAdd),
                ("addAll", "(Ljava/util/Collection;)Z") => return Some(Self::CollectionAddAll),
                ("remove", "(Ljava/lang/Object;)Z") => return Some(Self::CollectionRemoveObj),
                ("size", "()I") => return Some(Self::CollectionSize),
                ("isEmpty", "()Z") => return Some(Self::CollectionIsEmpty),
                ("contains", "(Ljava/lang/Object;)Z") => return Some(Self::CollectionContains),
                ("clear", "()V") => return Some(Self::CollectionClear),
                ("iterator", "()Ljava/util/Iterator;") => return Some(Self::IterableIterator),
                ("stream", "()Ljava/util/stream/Stream;")
                | ("parallelStream", "()Ljava/util/stream/Stream;") => {
                    return Some(Self::CollectionStream)
                }
                ("forEach", "(Ljava/util/function/Consumer;)V") => {
                    return Some(Self::IterableForEach)
                }
                ("removeIf", "(Ljava/util/function/Predicate;)Z") => {
                    return Some(Self::CollectionRemoveIf)
                }
                ("toArray", "()[Ljava/lang/Object;") => return Some(Self::CollectionToArray),
                ("toArray", "([Ljava/lang/Object;)[Ljava/lang/Object;") => {
                    return Some(Self::CollectionToArrayTyped)
                }
                ("toArray", "(Ljava/util/function/IntFunction;)[Ljava/lang/Object;") => {
                    return Some(Self::CollectionToArrayGen)
                }
                ("equals", "(Ljava/lang/Object;)Z") => return Some(Self::ObjectEquals),
                ("hashCode", "()I") => return Some(Self::ObjectHashCode),
                ("toString", "()Ljava/lang/String;") => return Some(Self::ObjectToString),
                _ => {}
            }
        }
        if !is_static && is_list_owner {
            match (name, descriptor) {
                ("add", "(ILjava/lang/Object;)V") => return Some(Self::ListAddAt),
                ("get", "(I)Ljava/lang/Object;") => return Some(Self::ListGet),
                ("set", "(ILjava/lang/Object;)Ljava/lang/Object;") => return Some(Self::ListSet),
                ("remove", "(I)Ljava/lang/Object;") => return Some(Self::ListRemoveIndex),
                ("indexOf", "(Ljava/lang/Object;)I") => return Some(Self::ListIndexOf),
                ("lastIndexOf", "(Ljava/lang/Object;)I") => return Some(Self::ListLastIndexOf),
                ("subList", "(II)Ljava/util/List;") => return Some(Self::ListSubList),
                ("sort", "(Ljava/util/Comparator;)V") => return Some(Self::ListSort),
                _ => {}
            }
        }
        if !is_static && is_map_owner {
            match (name, descriptor) {
                ("put", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;") => {
                    return Some(Self::MapPut)
                }
                ("putIfAbsent", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;") => {
                    return Some(Self::MapPutIfAbsent)
                }
                ("putAll", "(Ljava/util/Map;)V") => return Some(Self::MapPutAll),
                ("get", "(Ljava/lang/Object;)Ljava/lang/Object;") => return Some(Self::MapGet),
                ("getOrDefault", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;") => {
                    return Some(Self::MapGetOrDefault)
                }
                ("remove", "(Ljava/lang/Object;)Ljava/lang/Object;") => return Some(Self::MapRemove),
                ("containsKey", "(Ljava/lang/Object;)Z") => return Some(Self::MapContainsKey),
                ("containsValue", "(Ljava/lang/Object;)Z") => return Some(Self::MapContainsValue),
                ("size", "()I") => return Some(Self::CollectionSize),
                ("isEmpty", "()Z") => return Some(Self::CollectionIsEmpty),
                ("clear", "()V") => return Some(Self::CollectionClear),
                ("keySet", "()Ljava/util/Set;") => return Some(Self::MapKeySet),
                ("values", "()Ljava/util/Collection;") => return Some(Self::MapValues),
                ("entrySet", "()Ljava/util/Set;") => return Some(Self::MapEntrySet),
                ("forEach", "(Ljava/util/function/BiConsumer;)V") => return Some(Self::MapForEach),
                (
                    "computeIfAbsent",
                    "(Ljava/lang/Object;Ljava/util/function/Function;)Ljava/lang/Object;",
                ) => return Some(Self::MapComputeIfAbsent),
                (
                    "merge",
                    "(Ljava/lang/Object;Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;",
                ) => return Some(Self::MapMerge),
                ("equals", "(Ljava/lang/Object;)Z") => return Some(Self::ObjectEquals),
                ("hashCode", "()I") => return Some(Self::ObjectHashCode),
                ("toString", "()Ljava/lang/String;") => return Some(Self::ObjectToString),
                _ => {}
            }
        }
        if !is_static && is_throwable_owner {
            match (name, descriptor) {
                ("getMessage", "()Ljava/lang/String;") => return Some(Self::ThrowableGetMessage),
                ("getCause", "()Ljava/lang/Throwable;") => return Some(Self::ThrowableGetCause),
                ("addSuppressed", "(Ljava/lang/Throwable;)V") => {
                    return Some(Self::Ext(ExtPureOp::ThrowableAddSuppressed));
                }
                ("toString", "()Ljava/lang/String;") => return Some(Self::ObjectToString),
                _ => {}
            }
        }
        if is_static && class == "java/util/List" && name == "of" {
            if descriptor == "([Ljava/lang/Object;)Ljava/util/List;" {
                return Some(Self::ListOfArray);
            }
            if let Some(n) = count_object_params(descriptor, "Ljava/util/List;") {
                if n <= 10 {
                    return Some(Self::ListOf(n));
                }
            }
        }
        if is_static && class == "java/util/Set" && name == "of" {
            if descriptor == "([Ljava/lang/Object;)Ljava/util/Set;" {
                return Some(Self::SetOfArray);
            }
            if let Some(n) = count_object_params(descriptor, "Ljava/util/Set;") {
                if n <= 10 {
                    return Some(Self::SetOf(n));
                }
            }
        }
        if is_static && class == "java/util/Map" && name == "of" {
            if let Some(n) = count_object_params(descriptor, "Ljava/util/Map;") {
                if n % 2 == 0 && n <= 20 {
                    return Some(Self::MapOfPairs(n / 2));
                }
            }
        }
        match (is_static, class, name, descriptor) {
            (true, "java/util/Objects", "requireNonNull", "(Ljava/lang/Object;)Ljava/lang/Object;") => {
                Some(Self::ObjectsRequireNonNull)
            }
            (
                true,
                "java/util/Objects",
                "requireNonNull",
                "(Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/Object;",
            ) => Some(Self::ObjectsRequireNonNullMsg),
            (true, "java/util/Objects", "equals", "(Ljava/lang/Object;Ljava/lang/Object;)Z") => {
                Some(Self::ObjectsEquals)
            }
            (true, "java/util/Objects", "isNull", "(Ljava/lang/Object;)Z") => {
                Some(Self::ObjectsIsNull)
            }
            (true, "java/util/Objects", "nonNull", "(Ljava/lang/Object;)Z") => {
                Some(Self::ObjectsNonNull)
            }
            (true, "java/util/Objects", "hashCode", "(Ljava/lang/Object;)I") => {
                Some(Self::ObjectsHashCode)
            }
            (true, "java/util/Objects", "toString", "(Ljava/lang/Object;)Ljava/lang/String;") => {
                Some(Self::ObjectsToString)
            }
            (
                true,
                "java/util/Objects",
                "toString",
                "(Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/String;",
            ) => Some(Self::ObjectsToStringDefault),
            (false, "java/lang/Object", "equals", "(Ljava/lang/Object;)Z") => {
                Some(Self::ObjectEquals)
            }
            (false, "java/lang/Object", "hashCode", "()I") => Some(Self::ObjectHashCode),
            (false, "java/lang/Object", "toString", "()Ljava/lang/String;") => {
                Some(Self::ObjectToString)
            }
            (
                true,
                "kotlin/jvm/internal/Intrinsics",
                "checkNotNullParameter" | "checkNotNullExpressionValue" | "checkNotNull",
                "(Ljava/lang/Object;Ljava/lang/String;)V",
            ) => Some(Self::KotlinCheckNotNull),
            (
                true,
                "kotlin/jvm/internal/Intrinsics",
                "checkNotNull",
                "(Ljava/lang/Object;)V",
            ) => Some(Self::KotlinCheckNotNull1),
            (
                true,
                "kotlin/jvm/internal/Intrinsics",
                "areEqual",
                "(Ljava/lang/Object;Ljava/lang/Object;)Z",
            ) => Some(Self::ObjectsEquals),
            (true, "java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;") => {
                Some(Self::BoxBoolean)
            }
            (false, "java/lang/Boolean", "booleanValue", "()Z") => Some(Self::UnboxBoolean),
            (true, "java/lang/Boolean", "parseBoolean", "(Ljava/lang/String;)Z") => {
                Some(Self::BooleanParseBoolean)
            }
            (true, "java/lang/Byte", "valueOf", "(B)Ljava/lang/Byte;") => Some(Self::BoxByte),
            (false, "java/lang/Byte", "byteValue", "()B") => Some(Self::UnboxByte),
            (true, "java/lang/Short", "valueOf", "(S)Ljava/lang/Short;") => Some(Self::BoxShort),
            (false, "java/lang/Short", "shortValue", "()S") => Some(Self::UnboxShort),
            (true, "java/lang/Character", "valueOf", "(C)Ljava/lang/Character;") => {
                Some(Self::BoxChar)
            }
            (false, "java/lang/Character", "charValue", "()C") => Some(Self::UnboxChar),
            (true, "java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;") => Some(Self::BoxInt),
            (false, "java/lang/Integer", "intValue", "()I") => Some(Self::UnboxInt),
            (true, "java/lang/Integer", "compare", "(II)I") => Some(Self::IntCompare),
            (true, "java/lang/Integer", "parseInt", "(Ljava/lang/String;)I") => {
                Some(Self::IntParseInt)
            }
            (true, "java/lang/Integer", "toString", "(I)Ljava/lang/String;") => {
                Some(Self::IntToString)
            }
            (true, "java/lang/Long", "valueOf", "(J)Ljava/lang/Long;") => Some(Self::BoxLong),
            (false, "java/lang/Long", "longValue", "()J") => Some(Self::UnboxLong),
            (true, "java/lang/Long", "compare", "(JJ)I") => Some(Self::LongCompare),
            (true, "java/lang/Long", "parseLong", "(Ljava/lang/String;)J") => {
                Some(Self::LongParseLong)
            }
            (true, "java/lang/Long", "toString", "(J)Ljava/lang/String;") => {
                Some(Self::LongToString)
            }
            (true, "java/lang/Float", "valueOf", "(F)Ljava/lang/Float;") => Some(Self::BoxFloat),
            (false, "java/lang/Float", "floatValue", "()F") => Some(Self::UnboxFloat),
            (true, "java/lang/Float", "isNaN", "(F)Z") => Some(Self::FloatIsNaN),
            (true, "java/lang/Float", "isFinite", "(F)Z") => Some(Self::FloatIsFinite),
            (true, "java/lang/Float", "compare", "(FF)I") => Some(Self::FloatCompare),
            (true, "java/lang/Float", "parseFloat", "(Ljava/lang/String;)F") => {
                Some(Self::FloatParseFloat)
            }
            (true, "java/lang/Double", "valueOf", "(D)Ljava/lang/Double;") => {
                Some(Self::BoxDouble)
            }
            (false, "java/lang/Double", "doubleValue", "()D") => Some(Self::UnboxDouble),
            (true, "java/lang/Double", "isNaN", "(D)Z") => Some(Self::DoubleIsNaN),
            (true, "java/lang/Double", "isFinite", "(D)Z") => Some(Self::DoubleIsFinite),
            (true, "java/lang/Double", "compare", "(DD)I") => Some(Self::DoubleCompare),
            (true, "java/lang/Double", "parseDouble", "(Ljava/lang/String;)D") => {
                Some(Self::DoubleParseDouble)
            }
            (false, "java/lang/String" | "java/lang/CharSequence", "length", "()I") => {
                Some(Self::StringLength)
            }
            (false, "java/lang/String" | "java/lang/CharSequence", "isEmpty", "()Z") => {
                Some(Self::StringIsEmpty)
            }
            (false, "java/lang/String", "equals", "(Ljava/lang/Object;)Z") => {
                Some(Self::StringEquals)
            }
            (false, "java/lang/String", "equalsIgnoreCase", "(Ljava/lang/String;)Z") => {
                Some(Self::StringEqualsIgnoreCase)
            }
            (false, "java/lang/String", "startsWith", "(Ljava/lang/String;)Z") => {
                Some(Self::StringStartsWith)
            }
            (false, "java/lang/String", "endsWith", "(Ljava/lang/String;)Z") => {
                Some(Self::StringEndsWith)
            }
            (false, "java/lang/String", "contains", "(Ljava/lang/CharSequence;)Z") => {
                Some(Self::StringContains)
            }
            (false, "java/lang/String", "concat", "(Ljava/lang/String;)Ljava/lang/String;") => {
                Some(Self::StringConcat)
            }
            (false, "java/lang/String", "toLowerCase", "()Ljava/lang/String;") => {
                Some(Self::StringToLowerCase)
            }
            (false, "java/lang/String", "toUpperCase", "()Ljava/lang/String;") => {
                Some(Self::StringToUpperCase)
            }
            (false, "java/lang/String", "trim", "()Ljava/lang/String;") => Some(Self::StringTrim),
            (false, "java/lang/String", "strip", "()Ljava/lang/String;") => Some(Self::StringStrip),
            (false, "java/lang/String", "substring", "(I)Ljava/lang/String;") => {
                Some(Self::StringSubstring1)
            }
            (false, "java/lang/String", "substring", "(II)Ljava/lang/String;") => {
                Some(Self::StringSubstring2)
            }
            (false, "java/lang/String" | "java/lang/CharSequence", "charAt", "(I)C") => {
                Some(Self::StringCharAt)
            }
            (false, "java/lang/String", "indexOf", "(I)I") => Some(Self::StringIndexOfChar),
            (false, "java/lang/String", "indexOf", "(Ljava/lang/String;)I") => {
                Some(Self::StringIndexOfStr)
            }
            (false, "java/lang/String", "lastIndexOf", "(I)I") => Some(Self::StringLastIndexOfChar),
            (false, "java/lang/String", "lastIndexOf", "(Ljava/lang/String;)I") => {
                Some(Self::StringLastIndexOfStr)
            }
            (false, "java/lang/String", "replace", "(CC)Ljava/lang/String;") => {
                Some(Self::StringReplaceChar)
            }
            (
                false,
                "java/lang/String",
                "replace",
                "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Ljava/lang/String;",
            ) => Some(Self::StringReplaceSeq),
            (false, "java/lang/String", "compareTo", "(Ljava/lang/String;)I") => {
                Some(Self::StringCompareTo)
            }
            (false, "java/lang/String", "hashCode", "()I") => Some(Self::StringHashCode),
            (false, "java/lang/String" | "java/lang/CharSequence", "toString", "()Ljava/lang/String;") => {
                Some(Self::StringToString)
            }
            (true, "java/lang/String", "valueOf", "(Z)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Boolean))
            }
            (true, "java/lang/String", "valueOf", "(C)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Char))
            }
            (true, "java/lang/String", "valueOf", "(I)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Int))
            }
            (true, "java/lang/String", "valueOf", "(J)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Long))
            }
            (true, "java/lang/String", "valueOf", "(F)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Float))
            }
            (true, "java/lang/String", "valueOf", "(D)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Double))
            }
            (true, "java/lang/String", "valueOf", "(Ljava/lang/Object;)Ljava/lang/String;") => {
                Some(Self::StringValueOf(StringConcatArg::Ref))
            }
            (false, "java/lang/Iterable", "iterator", "()Ljava/util/Iterator;") => {
                Some(Self::IterableIterator)
            }
            (false, "java/util/Iterator" | "java/util/ListIterator", "hasNext", "()Z") => {
                Some(Self::IteratorHasNext)
            }
            (
                false,
                "java/util/Iterator" | "java/util/ListIterator",
                "next",
                "()Ljava/lang/Object;",
            ) => Some(Self::IteratorNext),
            (false, "java/util/Iterator" | "java/util/ListIterator", "remove", "()V") => {
                Some(Self::IteratorRemove)
            }
            (
                false,
                "java/util/Map$Entry"
                | "java/util/AbstractMap$SimpleEntry"
                | "java/util/AbstractMap$SimpleImmutableEntry",
                "getKey",
                "()Ljava/lang/Object;",
            ) => Some(Self::MapEntryGetKey),
            (
                false,
                "java/util/Map$Entry"
                | "java/util/AbstractMap$SimpleEntry"
                | "java/util/AbstractMap$SimpleImmutableEntry",
                "getValue",
                "()Ljava/lang/Object;",
            ) => Some(Self::MapEntryGetValue),
            (true, "java/util/List", "copyOf", "(Ljava/util/Collection;)Ljava/util/List;") => {
                Some(Self::ListCopyOf)
            }
            (true, "java/util/Set", "copyOf", "(Ljava/util/Collection;)Ljava/util/Set;") => {
                Some(Self::SetCopyOf)
            }
            (true, "java/util/Map", "copyOf", "(Ljava/util/Map;)Ljava/util/Map;") => {
                Some(Self::MapCopyOf)
            }
            (true, "java/util/Collections", "emptyList", "()Ljava/util/List;") => {
                Some(Self::CollectionsEmptyList)
            }
            (true, "java/util/Collections", "emptySet", "()Ljava/util/Set;") => {
                Some(Self::CollectionsEmptySet)
            }
            (true, "java/util/Collections", "emptyMap", "()Ljava/util/Map;") => {
                Some(Self::CollectionsEmptyMap)
            }
            (
                true,
                "java/util/Collections",
                "singletonList",
                "(Ljava/lang/Object;)Ljava/util/List;",
            ) => Some(Self::CollectionsSingletonList),
            (true, "java/util/Collections", "singleton", "(Ljava/lang/Object;)Ljava/util/Set;") => {
                Some(Self::CollectionsSingleton)
            }
            (
                true,
                "java/util/Collections",
                "singletonMap",
                "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map;",
            ) => Some(Self::CollectionsSingletonMap),
            (
                true,
                "java/util/Collections",
                "unmodifiableList",
                "(Ljava/util/List;)Ljava/util/List;",
            )
            | (
                true,
                "java/util/Collections",
                "unmodifiableSet",
                "(Ljava/util/Set;)Ljava/util/Set;",
            )
            | (
                true,
                "java/util/Collections",
                "unmodifiableMap",
                "(Ljava/util/Map;)Ljava/util/Map;",
            )
            | (
                true,
                "java/util/Collections",
                "unmodifiableCollection",
                "(Ljava/util/Collection;)Ljava/util/Collection;",
            ) => Some(Self::CollectionsUnmodifiableCopy),
            (true, "java/util/Collections", "reverse", "(Ljava/util/List;)V") => {
                Some(Self::CollectionsReverse)
            }
            (true, "java/util/Arrays", "asList", "([Ljava/lang/Object;)Ljava/util/List;") => {
                Some(Self::ArraysAsList)
            }
            (true, "java/util/Arrays", "copyOf", "([Ljava/lang/Object;I)[Ljava/lang/Object;") => {
                Some(Self::ArraysCopyOfRef)
            }
            (true, "java/util/Arrays", "copyOf", "([II)[I") => Some(Self::ArraysCopyOfInt),
            (true, "java/util/Arrays", "equals", "([I[I)Z") => Some(Self::ArraysEqualsInt),
            (
                true,
                "java/util/Arrays",
                "equals",
                "([Ljava/lang/Object;[Ljava/lang/Object;)Z",
            ) => Some(Self::ArraysEqualsObj),
            (true, "java/util/Arrays", "fill", "([II)V") => Some(Self::ArraysFillInt),
            (true, "java/util/Arrays", "fill", "([Ljava/lang/Object;Ljava/lang/Object;)V") => {
                Some(Self::ArraysFillObj)
            }
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "append",
                "(Ljava/lang/String;)Ljava/lang/StringBuilder;"
                | "(Ljava/lang/String;)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderAppend(StringConcatArg::String)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "append",
                "(Ljava/lang/Object;)Ljava/lang/StringBuilder;"
                | "(Ljava/lang/Object;)Ljava/lang/StringBuffer;"
                | "(Ljava/lang/CharSequence;)Ljava/lang/StringBuilder;"
                | "(Ljava/lang/CharSequence;)Ljava/lang/StringBuffer;"
                | "(Ljava/lang/StringBuffer;)Ljava/lang/StringBuilder;"
                | "(Ljava/lang/StringBuffer;)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderAppend(StringConcatArg::Ref)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "append",
                "(Z)Ljava/lang/StringBuilder;" | "(Z)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderAppend(StringConcatArg::Boolean)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "append",
                "(C)Ljava/lang/StringBuilder;" | "(C)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderAppend(StringConcatArg::Char)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "append",
                "(I)Ljava/lang/StringBuilder;" | "(I)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderAppend(StringConcatArg::Int)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "append",
                "(J)Ljava/lang/StringBuilder;" | "(J)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderAppend(StringConcatArg::Long)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "append",
                "(F)Ljava/lang/StringBuilder;" | "(F)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderAppend(StringConcatArg::Float)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "append",
                "(D)Ljava/lang/StringBuilder;" | "(D)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderAppend(StringConcatArg::Double)),
            (false, "java/lang/StringBuilder" | "java/lang/StringBuffer", "toString", "()Ljava/lang/String;") => {
                Some(Self::StringBuilderToString)
            }
            (false, "java/lang/StringBuilder" | "java/lang/StringBuffer", "length", "()I") => {
                Some(Self::StringBuilderLength)
            }
            (false, "java/lang/StringBuilder" | "java/lang/StringBuffer", "isEmpty", "()Z") => {
                Some(Self::StringBuilderIsEmpty)
            }
            (false, "java/lang/StringBuilder" | "java/lang/StringBuffer", "setLength", "(I)V") => {
                Some(Self::StringBuilderSetLength)
            }
            (true, "java/util/Optional", "empty", "()Ljava/util/Optional;") => {
                Some(Self::OptionalEmpty)
            }
            (true, "java/util/Optional", "of", "(Ljava/lang/Object;)Ljava/util/Optional;") => {
                Some(Self::OptionalOf)
            }
            (
                true,
                "java/util/Optional",
                "ofNullable",
                "(Ljava/lang/Object;)Ljava/util/Optional;",
            ) => Some(Self::OptionalOfNullable),
            (false, "java/util/Optional", "isPresent", "()Z") => Some(Self::OptionalIsPresent),
            (false, "java/util/Optional", "isEmpty", "()Z") => Some(Self::OptionalIsEmpty),
            (false, "java/util/Optional", "get", "()Ljava/lang/Object;") => Some(Self::OptionalGet),
            (false, "java/util/Optional", "orElse", "(Ljava/lang/Object;)Ljava/lang/Object;") => {
                Some(Self::OptionalOrElse)
            }
            (false, "java/util/Optional", "equals", "(Ljava/lang/Object;)Z") => {
                Some(Self::ObjectEquals)
            }
            (false, "java/lang/Enum", "name", "()Ljava/lang/String;") => Some(Self::EnumName),
            (false, "java/lang/Enum", "ordinal", "()I") => Some(Self::EnumOrdinal),
            (false, "java/lang/Enum", "toString", "()Ljava/lang/String;") => Some(Self::EnumName),
            (false, "java/lang/Enum", "equals", "(Ljava/lang/Object;)Z") => Some(Self::ObjectEquals),
            (false, "java/lang/Enum", "compareTo", "(Ljava/lang/Enum;)I") => {
                Some(Self::EnumCompareTo)
            }
            // --- Non-reflective ClassToken / Enum.valueOf / EnumSet / String.format ---
            (false, "java/lang/Object", "getClass", "()Ljava/lang/Class;") => {
                Some(Self::ObjectGetClass)
            }
            (false, "java/lang/Class", "getName", "()Ljava/lang/String;") => {
                Some(Self::ClassGetName)
            }
            (false, "java/lang/Class", "getSimpleName", "()Ljava/lang/String;") => {
                Some(Self::ClassGetSimpleName)
            }
            (false, "java/lang/Class", "isInstance", "(Ljava/lang/Object;)Z") => {
                Some(Self::ClassIsInstance)
            }
            (false, "java/lang/Class", "cast", "(Ljava/lang/Object;)Ljava/lang/Object;") => {
                Some(Self::ClassCast)
            }
            (false, "java/lang/Class", "isAssignableFrom", "(Ljava/lang/Class;)Z") => {
                Some(Self::ClassIsAssignableFrom)
            }
            (false, "java/lang/Class", "isEnum", "()Z") => Some(Self::ClassIsEnum),
            (false, "java/lang/Class", "isPrimitive", "()Z") => Some(Self::ClassIsPrimitive),
            (false, "java/lang/Class", "getEnumConstants", "()[Ljava/lang/Object;") => {
                Some(Self::ClassGetEnumConstants)
            }
            (
                true,
                "java/lang/Enum",
                "valueOf",
                "(Ljava/lang/Class;Ljava/lang/String;)Ljava/lang/Enum;",
            ) => Some(Self::EnumValueOf),
            (true, "java/util/EnumSet", "noneOf", "(Ljava/lang/Class;)Ljava/util/EnumSet;") => {
                Some(Self::EnumSetNoneOf)
            }
            (true, "java/util/EnumSet", "allOf", "(Ljava/lang/Class;)Ljava/util/EnumSet;") => {
                Some(Self::EnumSetAllOf)
            }
            (true, "java/util/EnumSet", "of", "(Ljava/lang/Enum;)Ljava/util/EnumSet;") => {
                Some(Self::EnumSetOf(1))
            }
            (
                true,
                "java/util/EnumSet",
                "of",
                "(Ljava/lang/Enum;Ljava/lang/Enum;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetOf(2)),
            (
                true,
                "java/util/EnumSet",
                "of",
                "(Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetOf(3)),
            (
                true,
                "java/util/EnumSet",
                "of",
                "(Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetOf(4)),
            (
                true,
                "java/util/EnumSet",
                "of",
                "(Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;Ljava/lang/Enum;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetOf(5)),
            (
                true,
                "java/util/EnumSet",
                "of",
                "(Ljava/lang/Enum;[Ljava/lang/Enum;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetOfVarargs),
            (
                true,
                "java/util/EnumSet",
                "copyOf",
                "(Ljava/util/Collection;)Ljava/util/EnumSet;"
                    | "(Ljava/util/EnumSet;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetCopyOf),
            (
                true,
                "java/util/EnumSet",
                "complementOf",
                "(Ljava/util/EnumSet;)Ljava/util/EnumSet;",
            ) => Some(Self::EnumSetComplementOf),
            (
                true,
                "java/lang/String",
                "format",
                "(Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
            ) => Some(Self::StringFormat2),
            (
                true,
                "java/lang/String",
                "format",
                "(Ljava/util/Locale;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
            ) => Some(Self::StringFormatLocale),
            (
                false,
                "java/lang/String",
                "formatted",
                "([Ljava/lang/Object;)Ljava/lang/String;",
            ) => Some(Self::StringFormatted),
            (
                false,
                "java/lang/String",
                "toLowerCase",
                "(Ljava/util/Locale;)Ljava/lang/String;",
            ) => Some(Self::StringToLowerCaseLocale),
            (
                false,
                "java/lang/String",
                "toUpperCase",
                "(Ljava/util/Locale;)Ljava/lang/String;",
            ) => Some(Self::StringToUpperCaseLocale),
            // --- Bounded hook-local Stream / IntStream / Collectors / Comparator / Optional / Iterable ---
            (false, "java/lang/Iterable", "forEach", "(Ljava/util/function/Consumer;)V") => {
                Some(Self::IterableForEach)
            }
            (true, "java/util/stream/Stream", "empty", "()Ljava/util/stream/Stream;") => {
                Some(Self::StreamEmpty)
            }
            (
                true,
                "java/util/stream/Stream",
                "of",
                "(Ljava/lang/Object;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamOf1),
            (
                true,
                "java/util/stream/Stream",
                "of",
                "([Ljava/lang/Object;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamOfArray),
            (
                true,
                "java/util/stream/Stream",
                "ofNullable",
                "(Ljava/lang/Object;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamOfNullable),
            (
                true,
                "java/util/stream/Stream",
                "concat",
                "(Ljava/util/stream/Stream;Ljava/util/stream/Stream;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamConcat),
            (
                true,
                "java/util/Arrays",
                "stream",
                "([Ljava/lang/Object;)Ljava/util/stream/Stream;",
            ) => Some(Self::ArraysStreamObj),
            (true, "java/util/Arrays", "stream", "([I)Ljava/util/stream/IntStream;") => {
                Some(Self::ArraysStreamInt)
            }
            (true, "java/util/stream/IntStream", "empty", "()Ljava/util/stream/IntStream;") => {
                Some(Self::IntStreamEmpty)
            }
            (true, "java/util/stream/IntStream", "of", "([I)Ljava/util/stream/IntStream;") => {
                Some(Self::IntStreamOfArray)
            }
            (true, "java/util/stream/IntStream", "range", "(II)Ljava/util/stream/IntStream;") => {
                Some(Self::IntStreamRange)
            }
            (
                true,
                "java/util/stream/IntStream",
                "rangeClosed",
                "(II)Ljava/util/stream/IntStream;",
            ) => Some(Self::IntStreamRangeClosed),
            (
                false,
                "java/util/stream/Stream",
                "map",
                "(Ljava/util/function/Function;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamMap),
            (
                false,
                "java/util/stream/Stream",
                "filter",
                "(Ljava/util/function/Predicate;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamFilter),
            (
                false,
                "java/util/stream/Stream",
                "flatMap",
                "(Ljava/util/function/Function;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamFlatMap),
            (
                false,
                "java/util/stream/Stream",
                "peek",
                "(Ljava/util/function/Consumer;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamPeek),
            (false, "java/util/stream/Stream", "distinct", "()Ljava/util/stream/Stream;") => {
                Some(Self::StreamDistinct)
            }
            (false, "java/util/stream/Stream", "limit", "(J)Ljava/util/stream/Stream;") => {
                Some(Self::StreamLimit)
            }
            (false, "java/util/stream/Stream", "skip", "(J)Ljava/util/stream/Stream;") => {
                Some(Self::StreamSkip)
            }
            (false, "java/util/stream/Stream", "sorted", "()Ljava/util/stream/Stream;") => {
                Some(Self::StreamSorted0)
            }
            (
                false,
                "java/util/stream/Stream",
                "sorted",
                "(Ljava/util/Comparator;)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamSorted1),
            (
                false,
                "java/util/stream/Stream",
                "mapToInt",
                "(Ljava/util/function/ToIntFunction;)Ljava/util/stream/IntStream;",
            ) => Some(Self::StreamMapToInt),
            (false, "java/util/stream/Stream", "toList", "()Ljava/util/List;") => {
                Some(Self::StreamToList)
            }
            (
                false,
                "java/util/stream/Stream",
                "collect",
                "(Ljava/util/stream/Collector;)Ljava/lang/Object;",
            ) => Some(Self::StreamCollect),
            (
                false,
                "java/util/stream/Stream",
                "forEach" | "forEachOrdered",
                "(Ljava/util/function/Consumer;)V",
            ) => Some(Self::StreamForEach),
            (
                false,
                "java/util/stream/Stream",
                "findFirst" | "findAny",
                "()Ljava/util/Optional;",
            ) => Some(Self::StreamFindFirst),
            (
                false,
                "java/util/stream/Stream",
                "anyMatch",
                "(Ljava/util/function/Predicate;)Z",
            ) => Some(Self::StreamAnyMatch),
            (
                false,
                "java/util/stream/Stream",
                "allMatch",
                "(Ljava/util/function/Predicate;)Z",
            ) => Some(Self::StreamAllMatch),
            (
                false,
                "java/util/stream/Stream",
                "noneMatch",
                "(Ljava/util/function/Predicate;)Z",
            ) => Some(Self::StreamNoneMatch),
            (false, "java/util/stream/Stream", "count", "()J") => Some(Self::StreamCount),
            (false, "java/util/stream/Stream", "toArray", "()[Ljava/lang/Object;") => {
                Some(Self::StreamToArray0)
            }
            (
                false,
                "java/util/stream/Stream",
                "toArray",
                "(Ljava/util/function/IntFunction;)[Ljava/lang/Object;",
            ) => Some(Self::StreamToArrayTyped),
            (
                false,
                "java/util/stream/Stream",
                "reduce",
                "(Ljava/util/function/BinaryOperator;)Ljava/util/Optional;",
            ) => Some(Self::StreamReduce1),
            (
                false,
                "java/util/stream/Stream",
                "reduce",
                "(Ljava/lang/Object;Ljava/util/function/BinaryOperator;)Ljava/lang/Object;",
            ) => Some(Self::StreamReduce2),
            (
                false,
                "java/util/stream/Stream",
                "min",
                "(Ljava/util/Comparator;)Ljava/util/Optional;",
            ) => Some(Self::StreamMinMax(false)),
            (
                false,
                "java/util/stream/Stream",
                "max",
                "(Ljava/util/Comparator;)Ljava/util/Optional;",
            ) => Some(Self::StreamMinMax(true)),
            (
                false,
                "java/util/stream/IntStream",
                "map",
                "(Ljava/util/function/IntUnaryOperator;)Ljava/util/stream/IntStream;",
            ) => Some(Self::IntStreamMap),
            (
                false,
                "java/util/stream/IntStream",
                "filter",
                "(Ljava/util/function/IntPredicate;)Ljava/util/stream/IntStream;",
            ) => Some(Self::IntStreamFilter),
            (false, "java/util/stream/IntStream", "boxed", "()Ljava/util/stream/Stream;") => {
                Some(Self::IntStreamBoxed)
            }
            (
                false,
                "java/util/stream/IntStream",
                "mapToObj",
                "(Ljava/util/function/IntFunction;)Ljava/util/stream/Stream;",
            ) => Some(Self::IntStreamMapToObj),
            (false, "java/util/stream/IntStream", "sum", "()I") => Some(Self::IntStreamSum),
            (false, "java/util/stream/IntStream", "count", "()J") => Some(Self::IntStreamCount),
            (false, "java/util/stream/IntStream", "toArray", "()[I") => {
                Some(Self::IntStreamToArray)
            }
            (
                false,
                "java/util/stream/IntStream",
                "anyMatch",
                "(Ljava/util/function/IntPredicate;)Z",
            ) => Some(Self::IntStreamAnyMatch),
            (
                false,
                "java/util/stream/IntStream",
                "allMatch",
                "(Ljava/util/function/IntPredicate;)Z",
            ) => Some(Self::IntStreamAllMatch),
            (
                false,
                "java/util/stream/IntStream",
                "noneMatch",
                "(Ljava/util/function/IntPredicate;)Z",
            ) => Some(Self::IntStreamNoneMatch),
            (
                false,
                "java/util/stream/IntStream",
                "forEach" | "forEachOrdered",
                "(Ljava/util/function/IntConsumer;)V",
            ) => Some(Self::IntStreamForEach),
            (true, "java/util/stream/Collectors", "toList", "()Ljava/util/stream/Collector;") => {
                Some(Self::CollectorsToList)
            }
            (
                true,
                "java/util/stream/Collectors",
                "toUnmodifiableList",
                "()Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsToUnmodifiableList),
            (true, "java/util/stream/Collectors", "toSet", "()Ljava/util/stream/Collector;") => {
                Some(Self::CollectorsToSet)
            }
            (
                true,
                "java/util/stream/Collectors",
                "toUnmodifiableSet",
                "()Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsToUnmodifiableSet),
            (
                true,
                "java/util/stream/Collectors",
                "joining",
                "()Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsJoining0),
            (
                true,
                "java/util/stream/Collectors",
                "joining",
                "(Ljava/lang/CharSequence;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsJoining1),
            (
                true,
                "java/util/stream/Collectors",
                "joining",
                "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsJoining3),
            (
                true,
                "java/util/stream/Collectors",
                "toMap" | "toUnmodifiableMap",
                "(Ljava/util/function/Function;Ljava/util/function/Function;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsToMap2),
            (
                true,
                "java/util/stream/Collectors",
                "toMap" | "toUnmodifiableMap",
                "(Ljava/util/function/Function;Ljava/util/function/Function;Ljava/util/function/BinaryOperator;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsToMap3),
            (
                true,
                "java/util/stream/Collectors",
                "counting",
                "()Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsCounting),
            (true, "java/util/Comparator", "naturalOrder", "()Ljava/util/Comparator;") => {
                Some(Self::ComparatorNaturalOrder)
            }
            (true, "java/util/Comparator", "reverseOrder", "()Ljava/util/Comparator;") => {
                Some(Self::ComparatorReverseOrder)
            }
            (
                true,
                "java/util/Comparator",
                "comparing",
                "(Ljava/util/function/Function;)Ljava/util/Comparator;",
            ) => Some(Self::ComparatorComparing),
            (
                true,
                "java/util/Comparator",
                "comparingInt",
                "(Ljava/util/function/ToIntFunction;)Ljava/util/Comparator;",
            ) => Some(Self::ComparatorComparingInt),
            (false, "java/util/Comparator", "reversed", "()Ljava/util/Comparator;") => {
                Some(Self::ComparatorReversed)
            }
            (
                false,
                "java/util/Optional",
                "map",
                "(Ljava/util/function/Function;)Ljava/util/Optional;",
            ) => Some(Self::OptionalMap),
            (
                false,
                "java/util/Optional",
                "filter",
                "(Ljava/util/function/Predicate;)Ljava/util/Optional;",
            ) => Some(Self::OptionalFilter),
            (
                false,
                "java/util/Optional",
                "flatMap",
                "(Ljava/util/function/Function;)Ljava/util/Optional;",
            ) => Some(Self::OptionalFlatMap),
            (false, "java/util/Optional", "ifPresent", "(Ljava/util/function/Consumer;)V") => {
                Some(Self::OptionalIfPresent)
            }
            (
                false,
                "java/util/Optional",
                "ifPresentOrElse",
                "(Ljava/util/function/Consumer;Ljava/lang/Runnable;)V",
            ) => Some(Self::OptionalIfPresentOrElse),
            (
                false,
                "java/util/Optional",
                "orElseGet",
                "(Ljava/util/function/Supplier;)Ljava/lang/Object;",
            ) => Some(Self::OptionalOrElseGet),
            (false, "java/util/Optional", "orElseThrow", "()Ljava/lang/Object;") => {
                Some(Self::OptionalOrElseThrow0)
            }
            (
                false,
                "java/util/Optional",
                "orElseThrow",
                "(Ljava/util/function/Supplier;)Ljava/lang/Object;",
            ) => Some(Self::OptionalOrElseThrow1),
            (false, "java/util/Optional", "stream", "()Ljava/util/stream/Stream;") => {
                Some(Self::OptionalStream)
            }
            // --- Bounded hook-local pure Logger sink (SLF4J / Log4j / LogUtils) ---
            (
                true,
                "org/slf4j/LoggerFactory",
                "getLogger",
                "(Ljava/lang/String;)Lorg/slf4j/Logger;" | "(Ljava/lang/Class;)Lorg/slf4j/Logger;",
            ) => Some(Self::Slf4jGetLogger),
            (
                true,
                "org/apache/logging/log4j/LogManager",
                "getLogger",
                "()Lorg/apache/logging/log4j/Logger;",
            ) => Some(Self::Log4jGetLogger0),
            (
                true,
                "org/apache/logging/log4j/LogManager",
                "getLogger",
                "(Ljava/lang/String;)Lorg/apache/logging/log4j/Logger;"
                    | "(Ljava/lang/Class;)Lorg/apache/logging/log4j/Logger;"
                    | "(Ljava/lang/Object;)Lorg/apache/logging/log4j/Logger;",
            ) => Some(Self::Log4jGetLogger1),
            (true, "com/mojang/logging/LogUtils", "getLogger", "()Lorg/slf4j/Logger;") => {
                Some(Self::LogUtilsGetLogger)
            }
            (
                true,
                "java/util/logging/Logger",
                "getLogger",
                "(Ljava/lang/String;)Ljava/util/logging/Logger;",
            ) => Some(Self::JulGetLogger),
            (
                false,
                "java/util/logging/Logger",
                "info" | "warning" | "severe" | "config" | "fine" | "finer" | "finest",
                "(Ljava/lang/String;)V" | "(Ljava/util/function/Supplier;)V",
            ) => Some(Self::LoggerLog1),
            (
                false,
                "java/util/logging/Logger",
                "log",
                "(Ljava/util/logging/Level;Ljava/lang/String;)V"
                    | "(Ljava/util/logging/Level;Ljava/util/function/Supplier;)V",
            ) => Some(Self::LoggerLog2),
            (
                false,
                "java/util/logging/Logger",
                "log",
                "(Ljava/util/logging/Level;Ljava/lang/String;Ljava/lang/Object;)V"
                    | "(Ljava/util/logging/Level;Ljava/lang/String;[Ljava/lang/Object;)V"
                    | "(Ljava/util/logging/Level;Ljava/lang/String;Ljava/lang/Throwable;)V",
            ) => Some(Self::LoggerLog3),
            (
                false,
                "java/util/logging/Logger",
                "isLoggable",
                "(Ljava/util/logging/Level;)Z",
            ) => Some(Self::JulIsLoggable),
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger" | "java/util/logging/Logger",
                "getName",
                "()Ljava/lang/String;",
            ) => Some(Self::LoggerGetName),
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger",
                "info" | "warn" | "error" | "debug" | "trace" | "fatal",
                "(Ljava/lang/String;)V" | "(Ljava/lang/Object;)V",
            ) => Some(Self::LoggerLog1),
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger",
                "info" | "warn" | "error" | "debug" | "trace" | "fatal",
                "(Ljava/lang/String;Ljava/lang/Object;)V"
                    | "(Ljava/lang/String;[Ljava/lang/Object;)V"
                    | "(Ljava/lang/String;Ljava/lang/Throwable;)V"
                    | "(Ljava/lang/Object;Ljava/lang/Throwable;)V",
            ) => Some(Self::LoggerLog2),
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger",
                "info" | "warn" | "error" | "debug" | "trace" | "fatal",
                "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V",
            ) => Some(Self::LoggerLog3),
            (
                false,
                "org/apache/logging/log4j/Logger",
                "log",
                "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;)V"
                    | "(Lorg/apache/logging/log4j/Level;Ljava/lang/Object;)V",
            ) => Some(Self::LoggerLog2),
            (
                false,
                "org/apache/logging/log4j/Logger",
                "log",
                "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;Ljava/lang/Object;)V"
                    | "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;[Ljava/lang/Object;)V"
                    | "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;Ljava/lang/Throwable;)V",
            ) => Some(Self::LoggerLog3),
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger",
                "isDebugEnabled" | "isTraceEnabled",
                "()Z",
            ) => Some(Self::LoggerIsEnabled(false)),
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger",
                "isInfoEnabled" | "isWarnEnabled" | "isErrorEnabled" | "isFatalEnabled",
                "()Z",
            ) => Some(Self::LoggerIsEnabled(true)),
            // --- Bounded hook-local Mixin CallbackInfo / CallbackInfoReturnable ---
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfo"
                    | "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "cancel",
                "()V",
            ) => Some(Self::CallbackInfoCancel),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfo"
                    | "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "isCancelled",
                "()Z",
            ) => Some(Self::CallbackInfoIsCancelled),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfo"
                    | "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "isCancellable",
                "()Z",
            ) => Some(Self::CallbackInfoIsCancellable),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfo"
                    | "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getId",
                "()Ljava/lang/String;",
            ) => Some(Self::CallbackInfoGetId),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "setReturnValue",
                "(Ljava/lang/Object;)V",
            ) => Some(Self::CallbackInfoSetReturnValue),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getReturnValue",
                "()Ljava/lang/Object;",
            ) => Some(Self::CallbackInfoGetReturnValue),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getReturnValueZ",
                "()Z",
            ) => Some(Self::CallbackInfoGetReturnValueBool),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getReturnValueI" | "getReturnValueB" | "getReturnValueC" | "getReturnValueS",
                "()I" | "()B" | "()C" | "()S",
            ) => Some(Self::CallbackInfoGetReturnValueInt),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getReturnValueJ",
                "()J",
            ) => Some(Self::CallbackInfoGetReturnValueLong),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getReturnValueF",
                "()F",
            ) => Some(Self::CallbackInfoGetReturnValueFloat),
            (
                false,
                "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                "getReturnValueD",
                "()D",
            ) => Some(Self::CallbackInfoGetReturnValueDouble),
            // --- Pure declarative DFU DataResult / Codec / MapCodec / RecordCodecBuilder ---
            (
                true,
                "com/mojang/serialization/DataResult",
                "success",
                "(Ljava/lang/Object;)Lcom/mojang/serialization/DataResult;",
            ) => Some(Self::DataResultSuccess),
            (
                true,
                "com/mojang/serialization/DataResult",
                "error",
                "(Ljava/util/function/Supplier;)Lcom/mojang/serialization/DataResult;",
            ) => Some(Self::DataResultError),
            (false, "com/mojang/serialization/DataResult", "isSuccess", "()Z") => {
                Some(Self::DataResultIsSuccess)
            }
            (false, "com/mojang/serialization/DataResult", "isError", "()Z") => {
                Some(Self::DataResultIsError)
            }
            (
                false,
                "com/mojang/serialization/DataResult",
                "result",
                "()Ljava/util/Optional;",
            ) => Some(Self::DataResultResult),
            (
                false,
                "com/mojang/serialization/DataResult",
                "error",
                "()Ljava/util/Optional;",
            ) => Some(Self::DataResultErrorOpt),
            (
                false,
                "com/mojang/serialization/DataResult",
                "getOrThrow" | "orThrow",
                "()Ljava/lang/Object;",
            ) => Some(Self::DataResultGetOrThrow0),
            (
                false,
                "com/mojang/serialization/DataResult",
                "getOrThrow",
                "(Ljava/util/function/Function;)Ljava/lang/Object;",
            ) => Some(Self::DataResultGetOrThrow1),
            (
                false,
                "com/mojang/serialization/DataResult",
                "map",
                "(Ljava/util/function/Function;)Lcom/mojang/serialization/DataResult;",
            ) => Some(Self::DataResultMap),
            (
                false,
                "com/mojang/serialization/DataResult",
                "flatMap",
                "(Ljava/util/function/Function;)Lcom/mojang/serialization/DataResult;",
            ) => Some(Self::DataResultFlatMap),
            (
                false,
                "com/mojang/serialization/DataResult",
                "promotePartial",
                "(Ljava/util/function/Consumer;)Lcom/mojang/serialization/DataResult;",
            ) => Some(Self::DataResultPromotePartial),
            (
                false,
                "com/mojang/serialization/Codec"
                    | "com/mojang/serialization/codecs/PrimitiveCodec"
                    | "com/mojang/serialization/Codec$ResultFunction",
                "fieldOf",
                "(Ljava/lang/String;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::CodecFieldOf),
            (
                false,
                "com/mojang/serialization/Codec"
                    | "com/mojang/serialization/codecs/PrimitiveCodec",
                "optionalFieldOf",
                "(Ljava/lang/String;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::CodecOptionalFieldOf1),
            (
                false,
                "com/mojang/serialization/Codec"
                    | "com/mojang/serialization/codecs/PrimitiveCodec",
                "optionalFieldOf",
                "(Ljava/lang/String;Ljava/lang/Object;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::CodecOptionalFieldOf2),
            (
                false,
                "com/mojang/serialization/MapCodec",
                "forGetter",
                "(Ljava/util/function/Function;)Lcom/mojang/serialization/codecs/RecordCodecBuilder;",
            ) => Some(Self::CodecForGetter),
            (
                false,
                "com/mojang/serialization/Codec"
                    | "com/mojang/serialization/codecs/PrimitiveCodec",
                "listOf",
                "()Lcom/mojang/serialization/Codec;",
            ) => Some(Self::CodecListOf),
            (
                false,
                "com/mojang/serialization/Codec"
                    | "com/mojang/serialization/codecs/PrimitiveCodec"
                    | "com/mojang/serialization/MapCodec",
                "xmap" | "comapFlatMap" | "flatXmap" | "flatComapMap",
                "(Ljava/util/function/Function;Ljava/util/function/Function;)Lcom/mojang/serialization/Codec;"
                    | "(Ljava/util/function/Function;Ljava/util/function/Function;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::CodecXmap),
            (
                false,
                "com/mojang/serialization/Codec"
                    | "com/mojang/serialization/codecs/PrimitiveCodec"
                    | "com/mojang/serialization/MapCodec",
                "validate",
                "(Ljava/util/function/Function;)Lcom/mojang/serialization/Codec;"
                    | "(Ljava/util/function/Function;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::CodecValidate),
            (
                true,
                "com/mojang/serialization/Codec" | "com/mojang/serialization/MapCodec",
                "unit",
                "(Ljava/lang/Object;)Lcom/mojang/serialization/Codec;"
                    | "(Ljava/util/function/Supplier;)Lcom/mojang/serialization/Codec;"
                    | "(Ljava/lang/Object;)Lcom/mojang/serialization/MapCodec;"
                    | "(Ljava/util/function/Supplier;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::CodecUnit),
            (
                false,
                "com/mojang/serialization/MapCodec",
                "codec",
                "()Lcom/mojang/serialization/Codec;",
            ) => Some(Self::CodecCodec),
            (
                true,
                "com/mojang/serialization/codecs/RecordCodecBuilder",
                "create",
                "(Ljava/util/function/Function;)Lcom/mojang/serialization/Codec;",
            ) => Some(Self::RecordCodecBuilderCreate),
            (
                true,
                "com/mojang/serialization/codecs/RecordCodecBuilder",
                "mapCodec",
                "(Ljava/util/function/Function;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::RecordCodecBuilderMapCodec),
            _ => {
                if !is_static
                    && class == "com/mojang/serialization/codecs/RecordCodecBuilder$Instance"
                    && name == "group"
                {
                    if let Some(n) = count_dfu_app_params(descriptor) {
                        return Some(Self::CodecInstanceGroup(n));
                    }
                }
                if !is_static && name == "apply" && is_products_apply(class, descriptor) {
                    return Some(Self::CodecProductsApply);
                }
                if is_static {
                    match (class, name, descriptor) {
                        ("com/google/common/collect/Lists", "newArrayList", "()Ljava/util/ArrayList;") => {
                            return Some(Self::GuavaNewList0("java/util/ArrayList"));
                        }
                        ("com/google/common/collect/Lists", "newLinkedList", "()Ljava/util/LinkedList;") => {
                            return Some(Self::GuavaNewList0("java/util/LinkedList"));
                        }
                        (
                            "com/google/common/collect/Lists",
                            "newArrayListWithExpectedSize" | "newArrayListWithCapacity",
                            "(I)Ljava/util/ArrayList;",
                        ) => return Some(Self::GuavaNewListCapacity),
                        (
                            "com/google/common/collect/Lists",
                            "newArrayList",
                            "([Ljava/lang/Object;)Ljava/util/ArrayList;",
                        ) => return Some(Self::GuavaNewListArray),
                        (
                            "com/google/common/collect/Lists",
                            "newArrayList",
                            "(Ljava/lang/Iterable;)Ljava/util/ArrayList;",
                        ) => return Some(Self::GuavaNewListIterable),
                        ("com/google/common/collect/Sets", "newHashSet", "()Ljava/util/HashSet;") => {
                            return Some(Self::GuavaNewSet0("java/util/HashSet"));
                        }
                        (
                            "com/google/common/collect/Sets",
                            "newLinkedHashSet",
                            "()Ljava/util/LinkedHashSet;",
                        ) => return Some(Self::GuavaNewSet0("java/util/LinkedHashSet")),
                        (
                            "com/google/common/collect/Sets",
                            "newHashSet",
                            "([Ljava/lang/Object;)Ljava/util/HashSet;",
                        ) => return Some(Self::GuavaNewSetArray),
                        (
                            "com/google/common/collect/Sets",
                            "newHashSet",
                            "(Ljava/lang/Iterable;)Ljava/util/HashSet;",
                        ) => return Some(Self::GuavaNewSetIterable),
                        ("com/google/common/collect/Maps", "newHashMap", "()Ljava/util/HashMap;") => {
                            return Some(Self::GuavaNewMap0("java/util/HashMap"));
                        }
                        (
                            "com/google/common/collect/Maps",
                            "newLinkedHashMap",
                            "()Ljava/util/LinkedHashMap;",
                        ) => return Some(Self::GuavaNewMap0("java/util/LinkedHashMap")),
                        (
                            "com/google/common/collect/Maps",
                            "newHashMapWithExpectedSize",
                            "(I)Ljava/util/HashMap;",
                        ) => return Some(Self::GuavaNewMapCapacity),
                        (
                            "net/minecraft/Util",
                            "make",
                            "(Ljava/lang/Object;Ljava/util/function/Consumer;)Ljava/lang/Object;",
                        ) => return Some(Self::UtilMakeConsumer),
                        (
                            "net/minecraft/Util",
                            "make",
                            "(Ljava/util/function/Supplier;)Ljava/lang/Object;",
                        ) => return Some(Self::UtilMakeSupplier),
                        (
                            "net/minecraft/Util",
                            "makeDescriptionId",
                            "(Ljava/lang/String;Lnet/minecraft/resources/ResourceLocation;)Ljava/lang/String;",
                        ) => return Some(Self::UtilMakeDescriptionId),
                        (
                            "net/minecraft/Util",
                            "copyAndAdd",
                            "(Ljava/util/List;Ljava/lang/Object;)Ljava/util/List;",
                        ) => return Some(Self::UtilCopyAndAdd),
                        (
                            "net/minecraft/Util",
                            "toMutableList",
                            "()Ljava/util/stream/Collector;",
                        ) => return Some(Self::CollectorsToList),
                        (
                            "net/minecraft/Util",
                            "getMillis" | "getNanos" | "getEpochMillis",
                            "()J",
                        ) => return Some(Self::UtilGetMillis),
                        (
                            "java/lang/ThreadLocal",
                            "withInitial",
                            "(Ljava/util/function/Supplier;)Ljava/lang/ThreadLocal;",
                        ) => return Some(Self::ThreadLocalWithInitial),
                        (
                            "java/util/concurrent/ConcurrentHashMap",
                            "newKeySet",
                            "()Ljava/util/concurrent/ConcurrentHashMap$KeySetView;",
                        ) => return Some(Self::ConcurrentHashMapNewKeySet0),
                        (
                            "java/util/concurrent/ConcurrentHashMap",
                            "newKeySet",
                            "(I)Ljava/util/concurrent/ConcurrentHashMap$KeySetView;",
                        ) => return Some(Self::ConcurrentHashMapNewKeySet1),
                        (
                            "java/util/function/Function",
                            "identity",
                            "()Ljava/util/function/Function;",
                        ) => return Some(Self::FunctionIdentity("java/util/function/Function")),
                        (
                            "java/util/function/UnaryOperator",
                            "identity",
                            "()Ljava/util/function/UnaryOperator;",
                        ) => return Some(Self::FunctionIdentity("java/util/function/UnaryOperator")),
                        (
                            "java/util/function/Predicate",
                            "not",
                            "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;",
                        ) => return Some(Self::PredicateNot),
                        (
                            "net/minecraft/Util",
                            "fixedSize",
                            "(Ljava/util/List;I)Lcom/mojang/serialization/DataResult;",
                        ) => return Some(Self::UtilFixedSizeList),
                        (
                            "net/minecraft/Util",
                            "fixedSize",
                            "(Ljava/util/stream/IntStream;I)Lcom/mojang/serialization/DataResult;",
                        ) => return Some(Self::UtilFixedSizeIntStream),
                        (
                            "net/minecraft/Util",
                            "createIndexLookup",
                            "(Ljava/util/List;)Ljava/util/function/ToIntFunction;",
                        ) => return Some(Self::UtilCreateIndexLookup),
                        (
                            "net/minecraft/Util",
                            "allOf",
                            "(Ljava/util/List;)Ljava/util/function/Predicate;",
                        ) => return Some(Self::UtilAllOf),
                        (
                            "net/minecraft/Util",
                            "anyOf",
                            "(Ljava/util/List;)Ljava/util/function/Predicate;",
                        ) => return Some(Self::UtilAnyOf),
                        (
                            "org/slf4j/MarkerFactory",
                            "getMarker" | "getDetachedMarker",
                            "(Ljava/lang/String;)Lorg/slf4j/Marker;",
                        ) => return Some(Self::Slf4jGetMarker),
                        (
                            "java/util/Map",
                            "entry",
                            "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map$Entry;",
                        ) => return Some(Self::MapEntry),
                        (
                            "java/util/Map",
                            "ofEntries",
                            "([Ljava/util/Map$Entry;)Ljava/util/Map;",
                        ) => return Some(Self::MapOfEntries),
                        (
                            "java/lang/StackWalker",
                            "getInstance",
                            "()Ljava/lang/StackWalker;",
                        ) => return Some(Self::StackWalkerGetInstance),
                        (
                            "java/lang/StackWalker",
                            "getInstance",
                            "(Ljava/lang/StackWalker$Option;)Ljava/lang/StackWalker;",
                        ) => return Some(Self::StackWalkerGetInstanceOption),
                        (
                            "java/lang/StackWalker",
                            "getInstance",
                            "(Ljava/util/Set;)Ljava/lang/StackWalker;",
                        ) => return Some(Self::StackWalkerGetInstanceSet),
                        (
                            "java/util/ServiceLoader",
                            "load",
                            "(Ljava/lang/Class;)Ljava/util/ServiceLoader;",
                        ) => return Some(Self::ServiceLoaderLoad),
                        (
                            "com/google/common/cache/CacheBuilder",
                            "newBuilder",
                            "()Lcom/google/common/cache/CacheBuilder;",
                        ) => return Some(Self::CacheBuilderNewBuilder),
                        (
                            "com/google/common/cache/CacheLoader",
                            "from",
                            "(Lcom/google/common/base/Function;)Lcom/google/common/cache/CacheLoader;"
                                | "(Ljava/util/function/Function;)Lcom/google/common/cache/CacheLoader;",
                        ) => return Some(Self::CacheLoaderFrom),
                        (
                            "org/apache/commons/lang3/StringEscapeUtils",
                            "escapeJava",
                            "(Ljava/lang/String;)Ljava/lang/String;",
                        ) => return Some(Self::StringEscapeJava),
                        (
                            "org/apache/commons/lang3/StringEscapeUtils",
                            "unescapeJava",
                            "(Ljava/lang/String;)Ljava/lang/String;",
                        ) => return Some(Self::StringUnescapeJava),
                        (
                            "io/netty/util/AttributeKey",
                            "valueOf" | "newInstance",
                            "(Ljava/lang/String;)Lio/netty/util/AttributeKey;",
                        ) => return Some(Self::NettyAttributeKeyValueOf1),
                        (
                            "io/netty/util/AttributeKey",
                            "valueOf",
                            "(Ljava/lang/Class;Ljava/lang/String;)Lio/netty/util/AttributeKey;",
                        ) => return Some(Self::NettyAttributeKeyValueOf2),
                        ("org/joml/Math", "abs", "(F)F") => return Some(Self::JomlMath(JomlMathOp::AbsF)),
                        ("org/joml/Math", "abs", "(D)D") => return Some(Self::JomlMath(JomlMathOp::AbsD)),
                        ("org/joml/Math", "abs", "(I)I") => return Some(Self::JomlMath(JomlMathOp::AbsI)),
                        ("org/joml/Math", "min", "(FF)F") => return Some(Self::JomlMath(JomlMathOp::MinF)),
                        ("org/joml/Math", "min", "(DD)D") => return Some(Self::JomlMath(JomlMathOp::MinD)),
                        ("org/joml/Math", "min", "(II)I") => return Some(Self::JomlMath(JomlMathOp::MinI)),
                        ("org/joml/Math", "max", "(FF)F") => return Some(Self::JomlMath(JomlMathOp::MaxF)),
                        ("org/joml/Math", "max", "(DD)D") => return Some(Self::JomlMath(JomlMathOp::MaxD)),
                        ("org/joml/Math", "max", "(II)I") => return Some(Self::JomlMath(JomlMathOp::MaxI)),
                        ("org/joml/Math", "clamp", "(FFF)F") => return Some(Self::JomlMath(JomlMathOp::ClampF)),
                        ("org/joml/Math", "clamp", "(DDD)D") => return Some(Self::JomlMath(JomlMathOp::ClampD)),
                        ("org/joml/Math", "clamp", "(III)I") => return Some(Self::JomlMath(JomlMathOp::ClampI)),
                        ("org/joml/Math", "sin", "(F)F") => return Some(Self::JomlMath(JomlMathOp::SinF)),
                        ("org/joml/Math", "sin", "(D)D") => return Some(Self::JomlMath(JomlMathOp::SinD)),
                        ("org/joml/Math", "cos", "(F)F") => return Some(Self::JomlMath(JomlMathOp::CosF)),
                        ("org/joml/Math", "cos", "(D)D") => return Some(Self::JomlMath(JomlMathOp::CosD)),
                        ("org/joml/Math", "cosFromSin", "(FF)F") => {
                            return Some(Self::JomlMath(JomlMathOp::CosFromSinF));
                        }
                        ("org/joml/Math", "cosFromSin", "(DD)D") => {
                            return Some(Self::JomlMath(JomlMathOp::CosFromSinD));
                        }
                        ("org/joml/Math", "tan", "(F)F") => return Some(Self::JomlMath(JomlMathOp::TanF)),
                        ("org/joml/Math", "tan", "(D)D") => return Some(Self::JomlMath(JomlMathOp::TanD)),
                        ("org/joml/Math", "asin", "(F)F") => return Some(Self::JomlMath(JomlMathOp::AsinF)),
                        ("org/joml/Math", "asin", "(D)D") => return Some(Self::JomlMath(JomlMathOp::AsinD)),
                        ("org/joml/Math", "acos", "(F)F") => return Some(Self::JomlMath(JomlMathOp::AcosF)),
                        ("org/joml/Math", "acos", "(D)D") => return Some(Self::JomlMath(JomlMathOp::AcosD)),
                        ("org/joml/Math", "safeAsin", "(F)F") => {
                            return Some(Self::JomlMath(JomlMathOp::SafeAsinF));
                        }
                        ("org/joml/Math", "safeAsin", "(D)D") => {
                            return Some(Self::JomlMath(JomlMathOp::SafeAsinD));
                        }
                        ("org/joml/Math", "safeAcos", "(F)F") => {
                            return Some(Self::JomlMath(JomlMathOp::SafeAcosF));
                        }
                        ("org/joml/Math", "safeAcos", "(D)D") => {
                            return Some(Self::JomlMath(JomlMathOp::SafeAcosD));
                        }
                        ("org/joml/Math", "atan2", "(FF)F") => {
                            return Some(Self::JomlMath(JomlMathOp::Atan2F));
                        }
                        ("org/joml/Math", "atan2" | "fastAtan2", "(DD)D") => {
                            return Some(Self::JomlMath(JomlMathOp::Atan2D));
                        }
                        ("org/joml/Math", "sqrt", "(F)F") => return Some(Self::JomlMath(JomlMathOp::SqrtF)),
                        ("org/joml/Math", "sqrt", "(D)D") => return Some(Self::JomlMath(JomlMathOp::SqrtD)),
                        ("org/joml/Math", "invsqrt", "(F)F") => {
                            return Some(Self::JomlMath(JomlMathOp::InvSqrtF));
                        }
                        ("org/joml/Math", "invsqrt", "(D)D") => {
                            return Some(Self::JomlMath(JomlMathOp::InvSqrtD));
                        }
                        ("org/joml/Math", "fma", "(FFF)F") => return Some(Self::JomlMath(JomlMathOp::FmaF)),
                        ("org/joml/Math", "fma", "(DDD)D") => return Some(Self::JomlMath(JomlMathOp::FmaD)),
                        ("org/joml/Math", "lerp", "(FFF)F") => {
                            return Some(Self::JomlMath(JomlMathOp::LerpF));
                        }
                        ("org/joml/Math", "lerp", "(DDD)D") => {
                            return Some(Self::JomlMath(JomlMathOp::LerpD));
                        }
                        ("org/joml/Math", "floor", "(F)F") => {
                            return Some(Self::JomlMath(JomlMathOp::FloorF));
                        }
                        ("org/joml/Math", "floor", "(D)D") => {
                            return Some(Self::JomlMath(JomlMathOp::FloorD));
                        }
                        ("org/joml/Math", "ceil", "(F)F") => return Some(Self::JomlMath(JomlMathOp::CeilF)),
                        ("org/joml/Math", "ceil", "(D)D") => return Some(Self::JomlMath(JomlMathOp::CeilD)),
                        ("org/joml/Math", "round", "(F)I") => {
                            return Some(Self::JomlMath(JomlMathOp::RoundF));
                        }
                        ("org/joml/Math", "round", "(D)J") => {
                            return Some(Self::JomlMath(JomlMathOp::RoundD));
                        }
                        ("org/joml/Math", "roundHalfDown", "(F)I") => {
                            return Some(Self::JomlMath(JomlMathOp::RoundHalfDownF));
                        }
                        ("org/joml/Math", "roundHalfDown", "(D)I") => {
                            return Some(Self::JomlMath(JomlMathOp::RoundHalfDownD));
                        }
                        ("org/joml/Math", "roundHalfEven", "(F)I") => {
                            return Some(Self::JomlMath(JomlMathOp::RoundHalfEvenF));
                        }
                        ("org/joml/Math", "roundHalfEven", "(D)I") => {
                            return Some(Self::JomlMath(JomlMathOp::RoundHalfEvenD));
                        }
                        ("org/joml/Math", "roundHalfUp", "(F)I") => {
                            return Some(Self::JomlMath(JomlMathOp::RoundHalfUpF));
                        }
                        ("org/joml/Math", "roundHalfUp", "(D)I") => {
                            return Some(Self::JomlMath(JomlMathOp::RoundHalfUpD));
                        }
                        ("org/joml/Math", "roundUsing", "(FI)I") => {
                            return Some(Self::JomlMath(JomlMathOp::RoundUsingF));
                        }
                        ("org/joml/Math", "roundUsing", "(DI)I") => {
                            return Some(Self::JomlMath(JomlMathOp::RoundUsingD));
                        }
                        ("org/joml/Math", "toRadians", "(F)F") => {
                            return Some(Self::JomlMath(JomlMathOp::ToRadiansF));
                        }
                        ("org/joml/Math", "toRadians", "(D)D") => {
                            return Some(Self::JomlMath(JomlMathOp::ToRadiansD));
                        }
                        ("org/joml/Math", "toDegrees", "(D)D") => {
                            return Some(Self::JomlMath(JomlMathOp::ToDegreesD));
                        }
                        ("org/joml/Math", "exp", "(D)D") => return Some(Self::JomlMath(JomlMathOp::ExpD)),
                        ("org/joml/Math", "signum", "(F)F") => {
                            return Some(Self::JomlMath(JomlMathOp::SignumF));
                        }
                        ("org/joml/Math", "signum", "(D)D") => {
                            return Some(Self::JomlMath(JomlMathOp::SignumD));
                        }
                        ("org/joml/Math", "signum", "(I)I") => {
                            return Some(Self::JomlMath(JomlMathOp::SignumI));
                        }
                        ("org/joml/Math", "signum", "(J)I") => {
                            return Some(Self::JomlMath(JomlMathOp::SignumJ));
                        }
                        ("org/joml/Math", "isFinite", "(F)Z") => {
                            return Some(Self::JomlMath(JomlMathOp::IsFiniteF));
                        }
                        ("org/joml/Math", "isFinite", "(D)Z") => {
                            return Some(Self::JomlMath(JomlMathOp::IsFiniteD));
                        }
                        ("org/joml/Math", "absEqualsOne", "(F)Z") => {
                            return Some(Self::JomlMath(JomlMathOp::AbsEqualsOneF));
                        }
                        ("org/joml/Math", "absEqualsOne", "(D)Z") => {
                            return Some(Self::JomlMath(JomlMathOp::AbsEqualsOneD));
                        }
                        (
                            "net/neoforged/neoforge/data/loading/DatagenModLoader",
                            "isRunningDataGen",
                            "()Z",
                        ) => return Some(Self::DatagenIsRunning),
                        ("java/time/Duration", "ofNanos", "(J)Ljava/time/Duration;") => {
                            return Some(Self::DurationOfUnit(1));
                        }
                        ("java/time/Duration", "ofMillis", "(J)Ljava/time/Duration;") => {
                            return Some(Self::DurationOfUnit(1_000_000));
                        }
                        ("java/time/Duration", "ofSeconds", "(J)Ljava/time/Duration;") => {
                            return Some(Self::DurationOfUnit(1_000_000_000));
                        }
                        ("java/time/Duration", "ofSeconds", "(JJ)Ljava/time/Duration;") => {
                            return Some(Self::DurationOfSeconds2);
                        }
                        ("java/time/Duration", "ofMinutes", "(J)Ljava/time/Duration;") => {
                            return Some(Self::DurationOfUnit(60_000_000_000));
                        }
                        ("java/time/Duration", "ofHours", "(J)Ljava/time/Duration;") => {
                            return Some(Self::DurationOfUnit(3_600_000_000_000));
                        }
                        ("java/time/Duration", "ofDays", "(J)Ljava/time/Duration;") => {
                            return Some(Self::DurationOfUnit(86_400_000_000_000));
                        }
                        _ => {}
                    }
                } else {
                    if is_list_owner
                        || matches!(
                            class,
                            "java/util/Queue"
                                | "java/util/Deque"
                                | "java/util/ArrayDeque"
                                | "java/util/PriorityQueue"
                                | "java/util/SequencedCollection"
                                | "java/util/concurrent/ConcurrentLinkedQueue"
                                | "java/util/concurrent/ConcurrentLinkedDeque"
                        )
                    {
                        match (name, descriptor) {
                            ("getFirst" | "peek" | "peekFirst" | "element", "()Ljava/lang/Object;") => {
                                return Some(Self::ListGetFirst);
                            }
                            ("getLast" | "peekLast", "()Ljava/lang/Object;") => {
                                return Some(Self::ListGetLast);
                            }
                            (
                                "removeFirst" | "poll" | "pollFirst" | "pop" | "remove",
                                "()Ljava/lang/Object;",
                            ) => return Some(Self::ListRemoveFirst),
                            ("removeLast" | "pollLast", "()Ljava/lang/Object;") => {
                                return Some(Self::ListRemoveLast);
                            }
                            ("addFirst" | "push", "(Ljava/lang/Object;)V") => {
                                return Some(Self::ListAddFirst);
                            }
                            ("addLast", "(Ljava/lang/Object;)V") => {
                                return Some(Self::ListAddLast);
                            }
                            ("offerFirst", "(Ljava/lang/Object;)Z") => {
                                return Some(Self::ListOfferFirst);
                            }
                            ("offer" | "offerLast", "(Ljava/lang/Object;)Z") => {
                                return Some(Self::ListOfferLast);
                            }
                            (
                                "reversed",
                                "()Ljava/util/List;"
                                | "()Ljava/util/SequencedCollection;"
                                | "()Ljava/util/Deque;",
                            ) => return Some(Self::ListReversed),
                            _ => {}
                        }
                    }
                    match (class, name, descriptor) {
                        ("java/lang/ThreadLocal", "get", "()Ljava/lang/Object;") => {
                            return Some(Self::ThreadLocalGet);
                        }
                        ("java/lang/ThreadLocal", "set", "(Ljava/lang/Object;)V") => {
                            return Some(Self::ThreadLocalSet);
                        }
                        ("java/lang/ThreadLocal", "remove", "()V") => {
                            return Some(Self::ThreadLocalRemove);
                        }
                        (
                            "java/lang/ref/Reference"
                            | "java/lang/ref/WeakReference"
                            | "java/lang/ref/SoftReference",
                            "get",
                            "()Ljava/lang/Object;",
                        ) => return Some(Self::RefGet),
                        (
                            "java/lang/ref/Reference"
                            | "java/lang/ref/WeakReference"
                            | "java/lang/ref/SoftReference",
                            "clear",
                            "()V",
                        ) => return Some(Self::RefClear),
                        (
                            "java/util/function/Predicate",
                            "negate",
                            "()Ljava/util/function/Predicate;",
                        ) => return Some(Self::PredicateNegate),
                        (
                            "java/util/function/Predicate",
                            "and",
                            "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;",
                        ) => return Some(Self::PredicateAnd),
                        (
                            "java/util/function/Predicate",
                            "or",
                            "(Ljava/util/function/Predicate;)Ljava/util/function/Predicate;",
                        ) => return Some(Self::PredicateOr),
                        (
                            "java/util/function/Function",
                            "andThen",
                            "(Ljava/util/function/Function;)Ljava/util/function/Function;",
                        ) => return Some(Self::FunctionAndThen),
                        (
                            "java/util/function/Function",
                            "compose",
                            "(Ljava/util/function/Function;)Ljava/util/function/Function;",
                        ) => return Some(Self::FunctionCompose),
                        (
                            "java/util/function/Consumer",
                            "andThen",
                            "(Ljava/util/function/Consumer;)Ljava/util/function/Consumer;",
                        ) => return Some(Self::ConsumerAndThen),
                        ("java/time/Duration", "toNanos", "()J") => {
                            return Some(Self::DurationToUnit(1));
                        }
                        ("java/time/Duration", "toMillis", "()J") => {
                            return Some(Self::DurationToUnit(1_000_000));
                        }
                        ("java/time/Duration", "toSeconds" | "getSeconds", "()J") => {
                            return Some(Self::DurationToUnit(1_000_000_000));
                        }
                        ("java/time/Duration", "toMinutes", "()J") => {
                            return Some(Self::DurationToUnit(60_000_000_000));
                        }
                        ("java/time/Duration", "toHours", "()J") => {
                            return Some(Self::DurationToUnit(3_600_000_000_000));
                        }
                        ("java/time/Duration", "toDays", "()J") => {
                            return Some(Self::DurationToUnit(86_400_000_000_000));
                        }
                        ("java/time/Duration", "getNano", "()I") => {
                            return Some(Self::DurationGetNano);
                        }
                        ("java/time/Duration", "isZero", "()Z") => {
                            return Some(Self::DurationIsZero);
                        }
                        ("java/time/Duration", "isNegative", "()Z") => {
                            return Some(Self::DurationIsNegative);
                        }
                        ("java/time/Duration", "toString", "()Ljava/lang/String;") => {
                            return Some(Self::DurationToString);
                        }
                        ("java/math/MathContext", "getPrecision", "()I") => {
                            return Some(Self::MathContextGetPrecision);
                        }
                        (
                            "java/math/MathContext",
                            "getRoundingMode",
                            "()Ljava/math/RoundingMode;",
                        ) => return Some(Self::MathContextGetRoundingMode),
                        ("org/slf4j/Marker", "getName", "()Ljava/lang/String;") => {
                            return Some(Self::Slf4jMarkerGetName);
                        }
                        ("io/netty/util/AttributeKey", "name", "()Ljava/lang/String;") => {
                            return Some(Self::NettyAttributeKeyName);
                        }
                        ("io/netty/util/AttributeKey", "id", "()I") => {
                            return Some(Self::NettyAttributeKeyId);
                        }
                        ("org/joml/Matrix4f", "getRowColumn", "(II)F") => {
                            return Some(Self::Matrix4fGetRowColumn);
                        }
                        (
                            "org/joml/Matrix4f",
                            "setRowColumn",
                            "(IIF)Lorg/joml/Matrix4f;",
                        ) => return Some(Self::Matrix4fSetRowColumn),
                        ("org/joml/Matrix4f", "get", "(II)F") => {
                            return Some(Self::Matrix4fGetColRow);
                        }
                        ("org/joml/Matrix4f", "set", "(IIF)Lorg/joml/Matrix4f;") => {
                            return Some(Self::Matrix4fSetColRow);
                        }
                        (
                            "java/util/Properties",
                            "getProperty",
                            "(Ljava/lang/String;)Ljava/lang/String;",
                        ) => return Some(Self::MapGet),
                        (
                            "java/util/Properties",
                            "getProperty",
                            "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                        ) => return Some(Self::MapGetOrDefault),
                        (
                            "java/util/Properties",
                            "setProperty",
                            "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/Object;",
                        ) => return Some(Self::MapPut),
                        ("java/util/Properties", "stringPropertyNames", "()Ljava/util/Set;") => {
                            return Some(Self::MapKeySet);
                        }
                        ("java/util/concurrent/TimeUnit", "toNanos", "(J)J") => {
                            return Some(Self::TimeUnitToUnit(1));
                        }
                        ("java/util/concurrent/TimeUnit", "toMicros", "(J)J") => {
                            return Some(Self::TimeUnitToUnit(1_000));
                        }
                        ("java/util/concurrent/TimeUnit", "toMillis", "(J)J") => {
                            return Some(Self::TimeUnitToUnit(1_000_000));
                        }
                        ("java/util/concurrent/TimeUnit", "toSeconds", "(J)J") => {
                            return Some(Self::TimeUnitToUnit(1_000_000_000));
                        }
                        ("java/util/concurrent/TimeUnit", "toMinutes", "(J)J") => {
                            return Some(Self::TimeUnitToUnit(60_000_000_000));
                        }
                        ("java/util/concurrent/TimeUnit", "toHours", "(J)J") => {
                            return Some(Self::TimeUnitToUnit(3_600_000_000_000));
                        }
                        ("java/util/concurrent/TimeUnit", "toDays", "(J)J") => {
                            return Some(Self::TimeUnitToUnit(86_400_000_000_000));
                        }
                        (
                            "java/util/concurrent/TimeUnit",
                            "convert",
                            "(JLjava/util/concurrent/TimeUnit;)J",
                        ) => return Some(Self::TimeUnitConvert),
                        (
                            "java/lang/StackWalker",
                            "getCallerClass",
                            "()Ljava/lang/Class;",
                        ) => return Some(Self::StackWalkerGetCallerClass),
                        (
                            "java/util/ServiceLoader",
                            "findFirst",
                            "()Ljava/util/Optional;",
                        ) => return Some(Self::ServiceLoaderFindFirst),
                        (
                            "java/util/ServiceLoader",
                            "iterator",
                            "()Ljava/util/Iterator;",
                        ) => return Some(Self::ServiceLoaderIterator),
                        (
                            "java/util/ServiceLoader",
                            "stream",
                            "()Ljava/util/stream/Stream;",
                        ) => return Some(Self::ServiceLoaderStream),
                        (
                            "java/util/ServiceLoader$Provider",
                            "get",
                            "()Ljava/lang/Object;",
                        ) => return Some(Self::ServiceLoaderProviderGet),
                        (
                            "java/util/ServiceLoader$Provider",
                            "type",
                            "()Ljava/lang/Class;",
                        ) => return Some(Self::ServiceLoaderProviderType),
                        (
                            "com/google/common/cache/CacheBuilder",
                            "weakKeys" | "weakValues" | "softValues" | "recordStats",
                            "()Lcom/google/common/cache/CacheBuilder;",
                        ) => return Some(Self::CacheBuilderConfigNoop0),
                        (
                            "com/google/common/cache/CacheBuilder",
                            "initialCapacity" | "concurrencyLevel",
                            "(I)Lcom/google/common/cache/CacheBuilder;",
                        )
                        | (
                            "com/google/common/cache/CacheBuilder",
                            "expireAfterWrite" | "expireAfterAccess" | "refreshAfterWrite",
                            "(Ljava/time/Duration;)Lcom/google/common/cache/CacheBuilder;",
                        ) => return Some(Self::CacheBuilderConfigNoop1),
                        (
                            "com/google/common/cache/CacheBuilder",
                            "maximumSize" | "maximumWeight",
                            "(J)Lcom/google/common/cache/CacheBuilder;",
                        ) => return Some(Self::CacheBuilderConfigNoopLong),
                        (
                            "com/google/common/cache/CacheBuilder",
                            "expireAfterWrite" | "expireAfterAccess" | "refreshAfterWrite",
                            "(JLjava/util/concurrent/TimeUnit;)Lcom/google/common/cache/CacheBuilder;",
                        ) => return Some(Self::CacheBuilderConfigNoopLongUnit),
                        (
                            "com/google/common/cache/CacheBuilder",
                            "build",
                            "()Lcom/google/common/cache/Cache;",
                        ) => return Some(Self::CacheBuilderBuild0),
                        (
                            "com/google/common/cache/CacheBuilder",
                            "build",
                            "(Lcom/google/common/cache/CacheLoader;)Lcom/google/common/cache/LoadingCache;",
                        ) => return Some(Self::CacheBuilderBuild1),
                        (
                            "com/google/common/cache/Cache"
                                | "com/google/common/cache/LoadingCache",
                            "getIfPresent",
                            "(Ljava/lang/Object;)Ljava/lang/Object;",
                        ) => return Some(Self::CacheGetIfPresent),
                        (
                            "com/google/common/cache/Cache"
                                | "com/google/common/cache/LoadingCache",
                            "get",
                            "(Ljava/lang/Object;Ljava/util/concurrent/Callable;)Ljava/lang/Object;",
                        ) => return Some(Self::CacheGetWithCallable),
                        (
                            "com/google/common/cache/LoadingCache",
                            "get" | "getUnchecked" | "apply",
                            "(Ljava/lang/Object;)Ljava/lang/Object;",
                        ) => return Some(Self::CacheLoadingGet),
                        (
                            "com/google/common/cache/Cache"
                                | "com/google/common/cache/LoadingCache",
                            "put",
                            "(Ljava/lang/Object;Ljava/lang/Object;)V",
                        ) => return Some(Self::CachePut),
                        (
                            "com/google/common/cache/Cache"
                                | "com/google/common/cache/LoadingCache",
                            "putAll",
                            "(Ljava/util/Map;)V",
                        ) => return Some(Self::CachePutAll),
                        (
                            "com/google/common/cache/Cache"
                                | "com/google/common/cache/LoadingCache",
                            "invalidate",
                            "(Ljava/lang/Object;)V",
                        ) => return Some(Self::CacheInvalidate),
                        (
                            "com/google/common/cache/Cache"
                                | "com/google/common/cache/LoadingCache",
                            "invalidateAll",
                            "()V",
                        ) => return Some(Self::CacheInvalidateAll0),
                        (
                            "com/google/common/cache/Cache"
                                | "com/google/common/cache/LoadingCache",
                            "invalidateAll",
                            "(Ljava/lang/Iterable;)V",
                        ) => return Some(Self::CacheInvalidateAll1),
                        (
                            "com/google/common/cache/Cache"
                                | "com/google/common/cache/LoadingCache",
                            "size",
                            "()J",
                        ) => return Some(Self::CacheSize),
                        (
                            "com/google/common/cache/Cache"
                                | "com/google/common/cache/LoadingCache",
                            "asMap",
                            "()Ljava/util/concurrent/ConcurrentMap;",
                        ) => return Some(Self::CacheAsMap),
                        (
                            "com/google/common/cache/Cache"
                                | "com/google/common/cache/LoadingCache",
                            "cleanUp",
                            "()V",
                        ) => return Some(Self::CacheCleanUp),
                        _ => {}
                    }
                }
                if let Some(op) = RuntimeStdOp::resolve(is_static, class, name, descriptor) {
                    return Some(Self::RuntimeStd(op));
                }
                if let Some(op) = ExtPureOp::resolve(is_static, class, name, descriptor) {
                    return Some(Self::Ext(op));
                }
                // JVMS §5.4.3.4: `java/lang/Object` methods invoked on non-forbidden
                // JDK / Guava / DFU / functional interfaces (e.g. `Predicate.equals`).
                if !is_static
                    && !is_forbidden_class(class)
                    && (class.starts_with("java/util/")
                        || class.starts_with("java/lang/")
                        || class.starts_with("java/time/")
                        || class.starts_with("java/text/")
                        || class.starts_with("com/google/common/")
                        || class.starts_with("com/mojang/serialization/"))
                {
                    return match (name, descriptor) {
                        ("equals", "(Ljava/lang/Object;)Z") => Some(Self::ObjectEquals),
                        ("hashCode", "()I") => Some(Self::ObjectHashCode),
                        ("toString", "()Ljava/lang/String;") => Some(Self::ObjectToString),
                        ("getClass", "()Ljava/lang/Class;") => Some(Self::ObjectGetClass),
                        _ => None,
                    };
                }
                None
            }
        }
    }

}
