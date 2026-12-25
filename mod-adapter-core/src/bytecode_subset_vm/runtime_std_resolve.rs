// SPDX-License-Identifier: LGPL-3.0-or-later
//! `RuntimeStdOp` resolution, part 1: the bounded Gson, stream, concurrency, and text call sites.

use super::*;

impl RuntimeStdOp {
    pub(super) fn resolve(is_static: bool, class: &str, name: &str, descriptor: &str) -> Option<Self> {
        match (is_static, class, name, descriptor) {
            // Bounded pure in-memory GsonBuilder / Gson
            (
                false,
                "com/google/gson/GsonBuilder",
                "setPrettyPrinting"
                | "disableHtmlEscaping"
                | "serializeNulls"
                | "enableComplexMapKeySerialization"
                | "disableInnerClassSerialization"
                | "generateNonExecutableJson"
                | "excludeFieldsWithoutExposeAnnotation"
                | "setLenient"
                | "serializeSpecialFloatingPointValues",
                "()Lcom/google/gson/GsonBuilder;",
            ) => Some(Self::GsonBuilderConfig0),
            (
                false,
                "com/google/gson/GsonBuilder",
                "setFieldNamingPolicy"
                | "setFieldNamingStrategy"
                | "setLongSerializationPolicy"
                | "setDateFormat"
                | "setObjectToNumberStrategy"
                | "setNumberToNumberStrategy"
                | "setStrictness"
                | "setFormattingStyle"
                | "registerTypeAdapterFactory"
                | "addSerializationExclusionStrategy"
                | "addDeserializationExclusionStrategy"
                | "setExclusionStrategies"
                | "excludeFieldsWithModifiers",
                _,
            ) if descriptor.ends_with(")Lcom/google/gson/GsonBuilder;") => {
                if descriptor == "(II)Lcom/google/gson/GsonBuilder;" {
                    Some(Self::GsonBuilderConfigInt2)
                } else {
                    Some(Self::GsonBuilderConfig1)
                }
            }
            (false, "com/google/gson/GsonBuilder", "setVersion", "(D)Lcom/google/gson/GsonBuilder;") => {
                Some(Self::GsonBuilderConfigDouble)
            }
            (
                false,
                "com/google/gson/GsonBuilder",
                "registerTypeAdapter" | "registerTypeHierarchyAdapter",
                "(Ljava/lang/reflect/Type;Ljava/lang/Object;)Lcom/google/gson/GsonBuilder;"
                | "(Ljava/lang/Class;Ljava/lang/Object;)Lcom/google/gson/GsonBuilder;",
            ) => Some(Self::GsonBuilderRegisterAdapter),
            (false, "com/google/gson/GsonBuilder", "create", "()Lcom/google/gson/Gson;") => {
                Some(Self::GsonBuilderCreate)
            }
            (false, "com/google/gson/Gson", "newBuilder", "()Lcom/google/gson/GsonBuilder;") => {
                Some(Self::GsonNewBuilder)
            }
            (
                false,
                "com/google/gson/Gson",
                "toJson",
                "(Ljava/lang/Object;)Ljava/lang/String;"
                | "(Lcom/google/gson/JsonElement;)Ljava/lang/String;",
            ) => Some(Self::GsonToJson),
            (
                false,
                "com/google/gson/Gson",
                "toJsonTree",
                "(Ljava/lang/Object;)Lcom/google/gson/JsonElement;",
            ) => Some(Self::GsonToJsonTree),
            (
                false,
                "com/google/gson/Gson",
                "fromJson",
                "(Ljava/lang/String;Ljava/lang/Class;)Ljava/lang/Object;"
                | "(Ljava/io/Reader;Ljava/lang/Class;)Ljava/lang/Object;"
                | "(Lcom/google/gson/JsonElement;Ljava/lang/Class;)Ljava/lang/Object;"
                | "(Ljava/lang/String;Ljava/lang/reflect/Type;)Ljava/lang/Object;"
                | "(Ljava/io/Reader;Ljava/lang/reflect/Type;)Ljava/lang/Object;"
                | "(Lcom/google/gson/JsonElement;Ljava/lang/reflect/Type;)Ljava/lang/Object;",
            ) => Some(Self::GsonFromJson),
            (
                false,
                "com/google/gson/Gson",
                "toJson",
                "(Ljava/lang/Object;Ljava/lang/Appendable;)V"
                | "(Lcom/google/gson/JsonElement;Ljava/lang/Appendable;)V",
            ) => Some(Self::GsonToJsonAppendable),
            (
                false,
                "com/google/gson/Gson",
                "toJson",
                "(Ljava/lang/Object;Ljava/lang/reflect/Type;)Ljava/lang/String;",
            ) => Some(Self::GsonToJsonTyped),
            (
                true,
                "net/minecraft/util/GsonHelper",
                "parse",
                "(Ljava/io/Reader;)Lcom/google/gson/JsonObject;"
                | "(Ljava/lang/String;)Lcom/google/gson/JsonObject;",
            ) => Some(Self::GsonHelperParse),
            (
                true,
                "net/minecraft/util/GsonHelper",
                "fromJson",
                "(Lcom/google/gson/Gson;Ljava/io/Reader;Ljava/lang/Class;)Ljava/lang/Object;"
                | "(Lcom/google/gson/Gson;Ljava/lang/String;Ljava/lang/Class;)Ljava/lang/Object;",
            ) => Some(Self::GsonHelperFromJson),
            // Bounded synchronous CompletableFuture (zero async/thread pools)
            (
                true,
                "java/util/concurrent/CompletableFuture",
                "completedFuture",
                "(Ljava/lang/Object;)Ljava/util/concurrent/CompletableFuture;",
            ) => Some(Self::CfCompletedFuture),
            (
                true,
                "java/util/concurrent/CompletableFuture",
                "failedFuture",
                "(Ljava/lang/Throwable;)Ljava/util/concurrent/CompletableFuture;",
            ) => Some(Self::CfFailedFuture),
            (
                true,
                "java/util/concurrent/CompletableFuture",
                "allOf",
                "([Ljava/util/concurrent/CompletableFuture;)Ljava/util/concurrent/CompletableFuture;",
            ) => Some(Self::CfAllOf),
            (
                true,
                "java/util/concurrent/CompletableFuture",
                "anyOf",
                "([Ljava/util/concurrent/CompletableFuture;)Ljava/util/concurrent/CompletableFuture;",
            ) => Some(Self::CfAnyOf),
            (
                false,
                "java/util/concurrent/CompletableFuture",
                "complete",
                "(Ljava/lang/Object;)Z",
            ) => Some(Self::CfComplete),
            (
                false,
                "java/util/concurrent/CompletableFuture",
                "completeExceptionally",
                "(Ljava/lang/Throwable;)Z",
            ) => Some(Self::CfCompleteExceptionally),
            (
                false,
                "java/util/concurrent/CompletableFuture" | "java/util/concurrent/Future",
                "isDone",
                "()Z",
            ) => Some(Self::CfIsDone),
            (
                false,
                "java/util/concurrent/CompletableFuture",
                "isCompletedExceptionally",
                "()Z",
            ) => Some(Self::CfIsCompletedExceptionally),
            (
                false,
                "java/util/concurrent/CompletableFuture" | "java/util/concurrent/Future",
                "isCancelled",
                "()Z",
            ) => Some(Self::CfIsCancelled),
            (
                false,
                "java/util/concurrent/CompletableFuture" | "java/util/concurrent/Future",
                "join" | "get",
                "()Ljava/lang/Object;",
            ) => Some(Self::CfJoin),
            (
                false,
                "java/util/concurrent/CompletableFuture",
                "getNow",
                "(Ljava/lang/Object;)Ljava/lang/Object;",
            ) => Some(Self::CfGetNow),
            (
                false,
                "java/util/concurrent/CompletableFuture"
                | "java/util/concurrent/CompletionStage",
                "thenApply",
                "(Ljava/util/function/Function;)Ljava/util/concurrent/CompletableFuture;"
                | "(Ljava/util/function/Function;)Ljava/util/concurrent/CompletionStage;",
            ) => Some(Self::CfThenApply),
            (
                false,
                "java/util/concurrent/CompletableFuture"
                | "java/util/concurrent/CompletionStage",
                "thenCompose",
                "(Ljava/util/function/Function;)Ljava/util/concurrent/CompletableFuture;"
                | "(Ljava/util/function/Function;)Ljava/util/concurrent/CompletionStage;",
            ) => Some(Self::CfThenCompose),
            (
                false,
                "java/util/concurrent/CompletableFuture"
                | "java/util/concurrent/CompletionStage",
                "thenAccept",
                "(Ljava/util/function/Consumer;)Ljava/util/concurrent/CompletableFuture;"
                | "(Ljava/util/function/Consumer;)Ljava/util/concurrent/CompletionStage;",
            ) => Some(Self::CfThenAccept),
            (
                false,
                "java/util/concurrent/CompletableFuture"
                | "java/util/concurrent/CompletionStage",
                "thenRun",
                "(Ljava/lang/Runnable;)Ljava/util/concurrent/CompletableFuture;"
                | "(Ljava/lang/Runnable;)Ljava/util/concurrent/CompletionStage;",
            ) => Some(Self::CfThenRun),
            (
                false,
                "java/util/concurrent/CompletableFuture"
                | "java/util/concurrent/CompletionStage",
                "thenCombine",
                "(Ljava/util/concurrent/CompletionStage;Ljava/util/function/BiFunction;)Ljava/util/concurrent/CompletableFuture;"
                | "(Ljava/util/concurrent/CompletionStage;Ljava/util/function/BiFunction;)Ljava/util/concurrent/CompletionStage;",
            ) => Some(Self::CfThenCombine),
            (
                false,
                "java/util/concurrent/CompletableFuture"
                | "java/util/concurrent/CompletionStage",
                "exceptionally",
                "(Ljava/util/function/Function;)Ljava/util/concurrent/CompletableFuture;"
                | "(Ljava/util/function/Function;)Ljava/util/concurrent/CompletionStage;",
            ) => Some(Self::CfExceptionally),
            (
                false,
                "java/util/concurrent/CompletableFuture"
                | "java/util/concurrent/CompletionStage",
                "handle",
                "(Ljava/util/function/BiFunction;)Ljava/util/concurrent/CompletableFuture;"
                | "(Ljava/util/function/BiFunction;)Ljava/util/concurrent/CompletionStage;",
            ) => Some(Self::CfHandle),
            (
                false,
                "java/util/concurrent/CompletableFuture"
                | "java/util/concurrent/CompletionStage",
                "whenComplete",
                "(Ljava/util/function/BiConsumer;)Ljava/util/concurrent/CompletableFuture;"
                | "(Ljava/util/function/BiConsumer;)Ljava/util/concurrent/CompletionStage;",
            ) => Some(Self::CfWhenComplete),
            // Extended Collectors
            (
                true,
                "java/util/stream/Collectors",
                "toMap",
                "(Ljava/util/function/Function;Ljava/util/function/Function;Ljava/util/function/BinaryOperator;Ljava/util/function/Supplier;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsToMap4),
            (
                true,
                "java/util/stream/Collectors",
                "groupingBy",
                "(Ljava/util/function/Function;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsGroupingBy1),
            (
                true,
                "java/util/stream/Collectors",
                "groupingBy",
                "(Ljava/util/function/Function;Ljava/util/stream/Collector;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsGroupingBy2),
            (
                true,
                "java/util/stream/Collectors",
                "mapping",
                "(Ljava/util/function/Function;Ljava/util/stream/Collector;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsMapping),
            (
                true,
                "java/util/stream/Collectors",
                "partitioningBy",
                "(Ljava/util/function/Predicate;)Ljava/util/stream/Collector;",
            ) => Some(Self::CollectorsPartitioningBy1),
            // LongStream
            (true, "java/util/stream/LongStream", "empty", "()Ljava/util/stream/LongStream;") => {
                Some(Self::LongStreamEmpty)
            }
            (true, "java/util/stream/LongStream", "of", "(J)Ljava/util/stream/LongStream;") => {
                Some(Self::LongStreamOf1)
            }
            (true, "java/util/stream/LongStream", "of", "([J)Ljava/util/stream/LongStream;")
            | (true, "java/util/Arrays", "stream", "([J)Ljava/util/stream/LongStream;") => {
                Some(Self::LongStreamOfArray)
            }
            (true, "java/util/stream/LongStream", "range", "(JJ)Ljava/util/stream/LongStream;") => {
                Some(Self::LongStreamRange(false))
            }
            (
                true,
                "java/util/stream/LongStream",
                "rangeClosed",
                "(JJ)Ljava/util/stream/LongStream;",
            ) => Some(Self::LongStreamRange(true)),
            (
                false,
                "java/util/stream/LongStream",
                "map",
                "(Ljava/util/function/LongUnaryOperator;)Ljava/util/stream/LongStream;",
            ) => Some(Self::LongStreamMap),
            (
                false,
                "java/util/stream/LongStream",
                "filter",
                "(Ljava/util/function/LongPredicate;)Ljava/util/stream/LongStream;",
            ) => Some(Self::LongStreamFilter),
            (false, "java/util/stream/LongStream", "boxed", "()Ljava/util/stream/Stream;") => {
                Some(Self::LongStreamBoxed)
            }
            (
                false,
                "java/util/stream/LongStream",
                "mapToObj",
                "(Ljava/util/function/LongFunction;)Ljava/util/stream/Stream;",
            ) => Some(Self::LongStreamMapToObj),
            (false, "java/util/stream/LongStream", "sum", "()J") => Some(Self::LongStreamSum),
            (false, "java/util/stream/LongStream", "count", "()J") => Some(Self::LongStreamCount),
            (false, "java/util/stream/LongStream", "toArray", "()[J") => {
                Some(Self::LongStreamToArray)
            }
            (
                false,
                "java/util/stream/LongStream",
                "anyMatch",
                "(Ljava/util/function/LongPredicate;)Z",
            ) => Some(Self::LongStreamMatch(0)),
            (
                false,
                "java/util/stream/LongStream",
                "allMatch",
                "(Ljava/util/function/LongPredicate;)Z",
            ) => Some(Self::LongStreamMatch(1)),
            (
                false,
                "java/util/stream/LongStream",
                "noneMatch",
                "(Ljava/util/function/LongPredicate;)Z",
            ) => Some(Self::LongStreamMatch(2)),
            (
                false,
                "java/util/stream/LongStream",
                "forEach" | "forEachOrdered",
                "(Ljava/util/function/LongConsumer;)V",
            ) => Some(Self::LongStreamForEach),
            (false, "java/util/stream/LongStream", "distinct", "()Ljava/util/stream/LongStream;") => {
                Some(Self::LongStreamDistinct)
            }
            (false, "java/util/stream/LongStream", "sorted", "()Ljava/util/stream/LongStream;") => {
                Some(Self::LongStreamSorted)
            }
            (false, "java/util/stream/LongStream", "limit", "(J)Ljava/util/stream/LongStream;") => {
                Some(Self::LongStreamLimit)
            }
            (false, "java/util/stream/LongStream", "skip", "(J)Ljava/util/stream/LongStream;") => {
                Some(Self::LongStreamSkip)
            }
            (
                false,
                "java/util/stream/LongStream",
                "findFirst" | "findAny",
                "()Ljava/util/OptionalLong;",
            ) => Some(Self::LongStreamFindFirst),
            // DoubleStream
            (
                true,
                "java/util/stream/DoubleStream",
                "empty",
                "()Ljava/util/stream/DoubleStream;",
            ) => Some(Self::DoubleStreamEmpty),
            (
                true,
                "java/util/stream/DoubleStream",
                "of",
                "(D)Ljava/util/stream/DoubleStream;",
            ) => Some(Self::DoubleStreamOf1),
            (
                true,
                "java/util/stream/DoubleStream",
                "of",
                "([D)Ljava/util/stream/DoubleStream;",
            )
            | (true, "java/util/Arrays", "stream", "([D)Ljava/util/stream/DoubleStream;") => {
                Some(Self::DoubleStreamOfArray)
            }
            (
                false,
                "java/util/stream/DoubleStream",
                "map",
                "(Ljava/util/function/DoubleUnaryOperator;)Ljava/util/stream/DoubleStream;",
            ) => Some(Self::DoubleStreamMap),
            (
                false,
                "java/util/stream/DoubleStream",
                "filter",
                "(Ljava/util/function/DoublePredicate;)Ljava/util/stream/DoubleStream;",
            ) => Some(Self::DoubleStreamFilter),
            (false, "java/util/stream/DoubleStream", "boxed", "()Ljava/util/stream/Stream;") => {
                Some(Self::DoubleStreamBoxed)
            }
            (
                false,
                "java/util/stream/DoubleStream",
                "mapToObj",
                "(Ljava/util/function/DoubleFunction;)Ljava/util/stream/Stream;",
            ) => Some(Self::DoubleStreamMapToObj),
            (false, "java/util/stream/DoubleStream", "sum", "()D") => Some(Self::DoubleStreamSum),
            (false, "java/util/stream/DoubleStream", "count", "()J") => {
                Some(Self::DoubleStreamCount)
            }
            (false, "java/util/stream/DoubleStream", "toArray", "()[D") => {
                Some(Self::DoubleStreamToArray)
            }
            (
                false,
                "java/util/stream/DoubleStream",
                "anyMatch",
                "(Ljava/util/function/DoublePredicate;)Z",
            ) => Some(Self::DoubleStreamMatch(0)),
            (
                false,
                "java/util/stream/DoubleStream",
                "allMatch",
                "(Ljava/util/function/DoublePredicate;)Z",
            ) => Some(Self::DoubleStreamMatch(1)),
            (
                false,
                "java/util/stream/DoubleStream",
                "noneMatch",
                "(Ljava/util/function/DoublePredicate;)Z",
            ) => Some(Self::DoubleStreamMatch(2)),
            (
                false,
                "java/util/stream/DoubleStream",
                "forEach" | "forEachOrdered",
                "(Ljava/util/function/DoubleConsumer;)V",
            ) => Some(Self::DoubleStreamForEach),
            (
                false,
                "java/util/stream/DoubleStream",
                "distinct",
                "()Ljava/util/stream/DoubleStream;",
            ) => Some(Self::DoubleStreamDistinct),
            (
                false,
                "java/util/stream/DoubleStream",
                "sorted",
                "()Ljava/util/stream/DoubleStream;",
            ) => Some(Self::DoubleStreamSorted),
            (
                false,
                "java/util/stream/DoubleStream",
                "limit",
                "(J)Ljava/util/stream/DoubleStream;",
            ) => Some(Self::DoubleStreamLimit),
            (
                false,
                "java/util/stream/DoubleStream",
                "skip",
                "(J)Ljava/util/stream/DoubleStream;",
            ) => Some(Self::DoubleStreamSkip),
            (
                false,
                "java/util/stream/DoubleStream",
                "findFirst" | "findAny",
                "()Ljava/util/OptionalDouble;",
            ) => Some(Self::DoubleStreamFindFirst),
            // Guava BiMap / HashBiMap / ImmutableBiMap
            (
                true,
                "com/google/common/collect/HashBiMap",
                "create",
                "()Lcom/google/common/collect/HashBiMap;",
            ) => Some(Self::HashBiMapCreate0),
            (
                true,
                "com/google/common/collect/HashBiMap",
                "create",
                "(I)Lcom/google/common/collect/HashBiMap;",
            ) => Some(Self::HashBiMapCreate1),
            (
                true,
                "com/google/common/collect/HashBiMap",
                "create",
                "(Ljava/util/Map;)Lcom/google/common/collect/HashBiMap;",
            ) => Some(Self::HashBiMapCreateMap),
            (
                false,
                "com/google/common/collect/BiMap"
                | "com/google/common/collect/HashBiMap"
                | "com/google/common/collect/ImmutableBiMap",
                "inverse",
                "()Lcom/google/common/collect/BiMap;"
                | "()Lcom/google/common/collect/ImmutableBiMap;",
            ) => Some(Self::BiMapInverse),
            (
                false,
                "com/google/common/collect/BiMap" | "com/google/common/collect/HashBiMap",
                "forcePut",
                "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
            ) => Some(Self::BiMapForcePut),
            (
                false,
                "com/google/common/collect/BiMap"
                | "com/google/common/collect/HashBiMap"
                | "com/google/common/collect/ImmutableBiMap",
                "values",
                "()Ljava/util/Set;" | "()Lcom/google/common/collect/ImmutableSet;",
            ) => Some(Self::BiMapValues),
            (
                true,
                "com/google/common/collect/ImmutableBiMap",
                "of",
                "()Lcom/google/common/collect/ImmutableBiMap;",
            ) => Some(Self::ImmutableBiMapOf0),
            (
                true,
                "com/google/common/collect/ImmutableBiMap",
                "of",
                "(Ljava/lang/Object;Ljava/lang/Object;)Lcom/google/common/collect/ImmutableBiMap;",
            ) => Some(Self::ImmutableBiMapOf2),
            (
                true,
                "com/google/common/collect/ImmutableBiMap",
                "copyOf",
                "(Ljava/util/Map;)Lcom/google/common/collect/ImmutableBiMap;",
            ) => Some(Self::ImmutableBiMapCopyOf),
            // Kotlin non-reflective ClassToken / KClass metadata wrappers
            (
                true,
                "kotlin/jvm/internal/Reflection",
                "getOrCreateKotlinClass",
                "(Ljava/lang/Class;)Lkotlin/reflect/KClass;",
            )
            | (
                true,
                "kotlin/jvm/JvmClassMappingKt",
                "getKotlinClass",
                "(Ljava/lang/Class;)Lkotlin/reflect/KClass;",
            ) => Some(Self::KotlinGetOrCreateKClass),
            (
                true,
                "kotlin/jvm/JvmClassMappingKt",
                "getJavaClass" | "getJavaObjectType" | "getJavaPrimitiveType",
                "(Lkotlin/reflect/KClass;)Ljava/lang/Class;",
            ) => Some(Self::KotlinGetJavaClass),
            (false, "kotlin/reflect/KClass", "getSimpleName", "()Ljava/lang/String;") => {
                Some(Self::KotlinKClassSimpleName)
            }
            (false, "kotlin/reflect/KClass", "getQualifiedName", "()Ljava/lang/String;") => {
                Some(Self::KotlinKClassQualifiedName)
            }
            (false, "kotlin/reflect/KClass", "isInstance", "(Ljava/lang/Object;)Z") => {
                Some(Self::KotlinKClassIsInstance)
            }
            (
                true,
                "kotlin/jvm/internal/Reflection",
                "renderLambdaToString",
                "(Lkotlin/jvm/internal/Lambda;)Ljava/lang/String;"
                | "(Lkotlin/jvm/internal/FunctionBase;)Ljava/lang/String;",
            ) => Some(Self::KotlinRenderLambda),
            (
                true,
                "kotlin/jvm/internal/Reflection",
                "property0" | "property1" | "mutableProperty0" | "mutableProperty1" | "function",
                _,
            ) => Some(Self::KotlinPropPassthrough),
            // Pure net/minecraft/Util leaves
            (
                true,
                "net/minecraft/Util",
                "pauseInIde",
                "(Ljava/lang/Throwable;)Ljava/lang/Throwable;",
            ) => Some(Self::UtilPauseInIde),
            (true, "net/minecraft/Util", "logAndPauseIfInIde", "(Ljava/lang/String;)V") => {
                Some(Self::UtilLogAndPause1)
            }
            (
                true,
                "net/minecraft/Util",
                "logAndPauseIfInIde",
                "(Ljava/lang/String;Ljava/lang/Throwable;)V",
            ) => Some(Self::UtilLogAndPause2),
            (
                true,
                "net/minecraft/Util",
                "memoize",
                "(Ljava/util/function/Function;)Ljava/util/function/Function;",
            ) => Some(Self::UtilMemoize1),
            (
                true,
                "net/minecraft/Util",
                "memoize",
                "(Ljava/util/function/BiFunction;)Ljava/util/function/BiFunction;",
            ) => Some(Self::UtilMemoize2),
            (
                true,
                "net/minecraft/Util",
                "getOrElse",
                "(Ljava/util/Optional;Ljava/lang/Object;)Ljava/lang/Object;",
            ) => Some(Self::UtilGetOrElse),
            (
                true,
                "net/minecraft/Util",
                "copyAndPut",
                "(Ljava/util/Map;Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map;",
            ) => Some(Self::UtilCopyAndPut),
            (
                true,
                "net/minecraft/Util",
                "mapValues",
                "(Ljava/util/Map;Ljava/util/function/Function;)Ljava/util/Map;",
            ) => Some(Self::UtilMapValues),
            (
                true,
                "net/minecraft/Util",
                "prefix",
                "(Ljava/lang/String;Ljava/util/function/Consumer;)Ljava/util/function/Consumer;",
            ) => Some(Self::UtilPrefix),
            // Read-only Thread.currentThread() identity & deterministic single-thread ReentrantLock
            (true, "java/lang/Thread", "currentThread", "()Ljava/lang/Thread;") => {
                Some(Self::ThreadCurrentThread)
            }
            (false, "java/lang/Thread", "getName", "()Ljava/lang/String;") => {
                Some(Self::ThreadGetName)
            }
            (false, "java/lang/Thread", "getId" | "threadId", "()J") => Some(Self::ThreadGetId),
            (false, "java/lang/Thread", "isAlive", "()Z") => Some(Self::ThreadIsAlive),
            (false, "java/lang/Thread", "isInterrupted", "()Z") => Some(Self::ThreadIsInterrupted),
            (false, "java/lang/Thread", "isDaemon", "()Z") => Some(Self::ThreadIsDaemon),
            (false, "java/lang/Thread", "getPriority", "()I") => Some(Self::ThreadGetPriority),
            (
                false,
                "java/util/concurrent/locks/Lock"
                | "java/util/concurrent/locks/ReentrantLock"
                | "java/util/concurrent/locks/ReentrantReadWriteLock$ReadLock"
                | "java/util/concurrent/locks/ReentrantReadWriteLock$WriteLock",
                "lock" | "lockInterruptibly",
                "()V",
            ) => Some(Self::LockLock),
            (
                false,
                "java/util/concurrent/locks/Lock"
                | "java/util/concurrent/locks/ReentrantLock"
                | "java/util/concurrent/locks/ReentrantReadWriteLock$ReadLock"
                | "java/util/concurrent/locks/ReentrantReadWriteLock$WriteLock",
                "unlock",
                "()V",
            ) => Some(Self::LockUnlock),
            (
                false,
                "java/util/concurrent/locks/Lock"
                | "java/util/concurrent/locks/ReentrantLock"
                | "java/util/concurrent/locks/ReentrantReadWriteLock$ReadLock"
                | "java/util/concurrent/locks/ReentrantReadWriteLock$WriteLock",
                "tryLock",
                "()Z",
            ) => Some(Self::LockTryLock0),
            (
                false,
                "java/util/concurrent/locks/ReentrantLock"
                | "java/util/concurrent/locks/ReentrantReadWriteLock$WriteLock",
                "isHeldByCurrentThread" | "isLocked",
                "()Z",
            ) => Some(Self::LockIsHeld),
            (
                false,
                "java/util/concurrent/locks/ReadWriteLock"
                | "java/util/concurrent/locks/ReentrantReadWriteLock",
                "readLock" | "writeLock",
                "()Ljava/util/concurrent/locks/Lock;"
                | "()Ljava/util/concurrent/locks/ReentrantReadWriteLock$ReadLock;"
                | "()Ljava/util/concurrent/locks/ReentrantReadWriteLock$WriteLock;",
            ) => Some(Self::ReadWriteLockView),
            // Bounded Throwable stacktrace & Log4j MessageFactory & Object.clone
            (
                false,
                "java/lang/Throwable"
                | "java/lang/Exception"
                | "java/lang/RuntimeException"
                | "java/lang/Error"
                | "java/lang/IllegalArgumentException"
                | "java/lang/IllegalStateException"
                | "java/lang/NullPointerException"
                | "java/lang/UnsupportedOperationException"
                | "java/lang/IndexOutOfBoundsException"
                | "java/io/IOException",
                "printStackTrace",
                "()V",
            ) => Some(Self::ThrowablePrintStackTrace),
            (
                false,
                "java/lang/Throwable"
                | "java/lang/Exception"
                | "java/lang/RuntimeException"
                | "java/lang/Error"
                | "java/lang/IllegalArgumentException"
                | "java/lang/IllegalStateException"
                | "java/lang/NullPointerException",
                "getStackTrace",
                "()[Ljava/lang/StackTraceElement;",
            ) => Some(Self::ThrowableGetStackTrace),
            (false, "java/lang/StackTraceElement", "getClassName", "()Ljava/lang/String;") => {
                Some(Self::StackTraceElementStr(0))
            }
            (false, "java/lang/StackTraceElement", "getMethodName", "()Ljava/lang/String;") => {
                Some(Self::StackTraceElementStr(1))
            }
            (false, "java/lang/StackTraceElement", "getFileName", "()Ljava/lang/String;") => {
                Some(Self::StackTraceElementStr(2))
            }
            (false, "java/lang/StackTraceElement", "getLineNumber", "()I") => {
                Some(Self::StackTraceElementLine)
            }
            (
                false,
                "org/apache/logging/log4j/Logger",
                "getMessageFactory",
                "()Lorg/apache/logging/log4j/message/MessageFactory;",
            ) => Some(Self::Log4jGetMessageFactory),
            (
                false,
                "org/apache/logging/log4j/message/MessageFactory",
                "newMessage",
                "(Ljava/lang/String;)Lorg/apache/logging/log4j/message/Message;"
                | "(Ljava/lang/Object;)Lorg/apache/logging/log4j/message/Message;",
            ) => Some(Self::Log4jNewMessage1),
            (
                false,
                "org/apache/logging/log4j/message/MessageFactory",
                "newMessage",
                "(Ljava/lang/String;[Ljava/lang/Object;)Lorg/apache/logging/log4j/message/Message;",
            ) => Some(Self::Log4jNewMessageVarargs),
            (
                false,
                "org/apache/logging/log4j/message/Message",
                "getFormattedMessage" | "getFormat",
                "()Ljava/lang/String;",
            ) => Some(Self::Log4jMessageFormatted),
            (false, "java/lang/Object", "clone", "()Ljava/lang/Object;") => Some(Self::ObjectClone),
            // Pure immutable java/awt/Color (32-bit ARGB only)
            (false, "java/awt/Color", "getRGB", "()I") => Some(Self::ColorGetRgb),
            (false, "java/awt/Color", "getRed", "()I") => Some(Self::ColorGetChannel(0)),
            (false, "java/awt/Color", "getGreen", "()I") => Some(Self::ColorGetChannel(1)),
            (false, "java/awt/Color", "getBlue", "()I") => Some(Self::ColorGetChannel(2)),
            (false, "java/awt/Color", "getAlpha", "()I") => Some(Self::ColorGetChannel(3)),
            (false, "java/awt/Color", "brighter", "()Ljava/awt/Color;") => {
                Some(Self::ColorBrighter(true))
            }
            (false, "java/awt/Color", "darker", "()Ljava/awt/Color;") => {
                Some(Self::ColorBrighter(false))
            }
            (true, "java/awt/Color", "HSBtoRGB", "(FFF)I") => Some(Self::ColorHsbToRgb),
            (true, "java/awt/Color", "RGBtoHSB", "(III[F)[F") => Some(Self::ColorRgbToHsb),
            (true, "java/awt/Color", "getHSBColor", "(FFF)Ljava/awt/Color;") => {
                Some(Self::ColorGetHsbColor)
            }
            (true, "java/awt/Color", "decode", "(Ljava/lang/String;)Ljava/awt/Color;") => {
                Some(Self::ColorDecode)
            }
            // Pure DecimalFormat / NumberFormat / Date
            (
                true,
                "java/text/NumberFormat",
                "getInstance" | "getNumberInstance" | "getIntegerInstance" | "getPercentInstance",
                "()Ljava/text/NumberFormat;",
            ) => Some(Self::NumberFormatGetInstance),
            (
                false,
                "java/text/NumberFormat" | "java/text/DecimalFormat",
                "format",
                "(D)Ljava/lang/String;",
            ) => Some(Self::DecimalFormatFormatDouble),
            (
                false,
                "java/text/NumberFormat" | "java/text/DecimalFormat",
                "format",
                "(J)Ljava/lang/String;",
            ) => Some(Self::DecimalFormatFormatLong),
            (
                false,
                "java/text/Format"
                | "java/text/NumberFormat"
                | "java/text/DecimalFormat"
                | "java/text/DateFormat"
                | "java/text/SimpleDateFormat",
                "format",
                "(Ljava/lang/Object;)Ljava/lang/String;" | "(Ljava/util/Date;)Ljava/lang/String;",
            ) => Some(Self::DecimalFormatFormatObj),
            (
                false,
                "java/text/NumberFormat" | "java/text/DecimalFormat",
                "setMaximumFractionDigits"
                | "setMinimumFractionDigits"
                | "setMaximumIntegerDigits"
                | "setMinimumIntegerDigits"
                | "setGroupingUsed",
                "(I)V" | "(Z)V",
            ) => Some(Self::DecimalFormatSetInt),
            (false, "java/util/Date", "getTime", "()J") => Some(Self::DateGetTime),
            (false, "java/util/Date", "before", "(Ljava/util/Date;)Z") => {
                Some(Self::DateBeforeAfter(true))
            }
            (false, "java/util/Date", "after", "(Ljava/util/Date;)Z") => {
                Some(Self::DateBeforeAfter(false))
            }
            (false, "java/util/Date", "compareTo", "(Ljava/util/Date;)I") => {
                Some(Self::DateCompareTo)
            }
            // Pure non-reflective Enum.getDeclaringClass
            (false, "java/lang/Enum", "getDeclaringClass", "()Ljava/lang/Class;") => {
                Some(Self::EnumGetDeclaringClass)
            }
            // Pure bitmask predicates on java/lang/reflect/Modifier (zero reflection)
            (true, "java/lang/reflect/Modifier", "isPublic", "(I)Z") => {
                Some(Self::ModifierBitmask(0x0001))
            }
            (true, "java/lang/reflect/Modifier", "isPrivate", "(I)Z") => {
                Some(Self::ModifierBitmask(0x0002))
            }
            (true, "java/lang/reflect/Modifier", "isProtected", "(I)Z") => {
                Some(Self::ModifierBitmask(0x0004))
            }
            (true, "java/lang/reflect/Modifier", "isStatic", "(I)Z") => {
                Some(Self::ModifierBitmask(0x0008))
            }
            (true, "java/lang/reflect/Modifier", "isFinal", "(I)Z") => {
                Some(Self::ModifierBitmask(0x0010))
            }
            (true, "java/lang/reflect/Modifier", "isSynchronized", "(I)Z") => {
                Some(Self::ModifierBitmask(0x0020))
            }
            (true, "java/lang/reflect/Modifier", "isVolatile", "(I)Z") => {
                Some(Self::ModifierBitmask(0x0040))
            }
            (true, "java/lang/reflect/Modifier", "isTransient", "(I)Z") => {
                Some(Self::ModifierBitmask(0x0080))
            }
            (true, "java/lang/reflect/Modifier", "isNative", "(I)Z") => {
                Some(Self::ModifierBitmask(0x0100))
            }
            (true, "java/lang/reflect/Modifier", "isInterface", "(I)Z") => {
                Some(Self::ModifierBitmask(0x0200))
            }
            (true, "java/lang/reflect/Modifier", "isAbstract", "(I)Z") => {
                Some(Self::ModifierBitmask(0x0400))
            }
            (true, "java/lang/reflect/Modifier", "isStrict", "(I)Z") => {
                Some(Self::ModifierBitmask(0x0800))
            }
            // List.listIterator
            (
                false,
                "java/util/List"
                | "java/util/ArrayList"
                | "java/util/LinkedList"
                | "java/util/Vector"
                | "java/util/Stack"
                | "java/util/AbstractList"
                | "java/util/concurrent/CopyOnWriteArrayList",
                "listIterator",
                "()Ljava/util/ListIterator;",
            ) => Some(Self::ListListIterator0),
            (
                false,
                "java/util/List"
                | "java/util/ArrayList"
                | "java/util/LinkedList"
                | "java/util/Vector"
                | "java/util/Stack"
                | "java/util/AbstractList"
                | "java/util/concurrent/CopyOnWriteArrayList",
                "listIterator",
                "(I)Ljava/util/ListIterator;",
            ) => Some(Self::ListListIterator1),
            // Bounded pure Gson JsonParser
            (
                true,
                "com/google/gson/JsonParser",
                "parseString" | "parseReader",
                "(Ljava/lang/String;)Lcom/google/gson/JsonElement;"
                | "(Ljava/io/Reader;)Lcom/google/gson/JsonElement;",
            ) => Some(Self::JsonParserStatic),
            (
                false,
                "com/google/gson/JsonParser",
                "parse",
                "(Ljava/lang/String;)Lcom/google/gson/JsonElement;"
                | "(Ljava/io/Reader;)Lcom/google/gson/JsonElement;",
            ) => Some(Self::JsonParserInstance),
            // Netty Unpooled.buffer() / buffer(int, int)
            (true, "io/netty/buffer/Unpooled", "buffer", "()Lio/netty/buffer/ByteBuf;") => {
                Some(Self::UnpooledBuffer0)
            }
            (true, "io/netty/buffer/Unpooled", "buffer", "(II)Lio/netty/buffer/ByteBuf;") => {
                Some(Self::UnpooledBuffer2)
            }
            // Dedicated-server Dist predicates
            (
                false,
                "net/neoforged/api/distmarker/Dist" | "net/minecraftforge/api/distmarker/Dist",
                "isClient",
                "()Z",
            ) => Some(Self::DistIsClient(true)),
            (
                false,
                "net/neoforged/api/distmarker/Dist" | "net/minecraftforge/api/distmarker/Dist",
                "isDedicatedServer",
                "()Z",
            ) => Some(Self::DistIsClient(false)),
            // --- Wave 2 structural intrinsics ---
            // List.addAll(int, Collection)
            (
                false,
                "java/util/List"
                | "java/util/ArrayList"
                | "java/util/LinkedList"
                | "java/util/Vector"
                | "java/util/Stack"
                | "java/util/AbstractList"
                | "java/util/concurrent/CopyOnWriteArrayList",
                "addAll",
                "(ILjava/util/Collection;)Z",
            ) => Some(Self::ListAddAllAt),
            // StringBuilder / StringBuffer extra pure ops
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "append",
                "(Ljava/lang/CharSequence;II)Ljava/lang/StringBuilder;"
                | "(Ljava/lang/CharSequence;II)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderSubOp(0)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "append",
                "([C)Ljava/lang/StringBuilder;" | "([C)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderSubOp(1)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "append",
                "([CII)Ljava/lang/StringBuilder;" | "([CII)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderSubOp(2)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "delete",
                "(II)Ljava/lang/StringBuilder;" | "(II)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderSubOp(3)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "deleteCharAt",
                "(I)Ljava/lang/StringBuilder;" | "(I)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderSubOp(4)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "replace",
                "(IILjava/lang/String;)Ljava/lang/StringBuilder;"
                | "(IILjava/lang/String;)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderSubOp(5)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "insert",
                "(ILjava/lang/String;)Ljava/lang/StringBuilder;"
                | "(ILjava/lang/String;)Ljava/lang/StringBuffer;"
                | "(ILjava/lang/Object;)Ljava/lang/StringBuilder;"
                | "(ILjava/lang/Object;)Ljava/lang/StringBuffer;"
                | "(ILjava/lang/CharSequence;)Ljava/lang/StringBuilder;"
                | "(ILjava/lang/CharSequence;)Ljava/lang/StringBuffer;"
                | "(IC)Ljava/lang/StringBuilder;"
                | "(IC)Ljava/lang/StringBuffer;"
                | "(II)Ljava/lang/StringBuilder;"
                | "(II)Ljava/lang/StringBuffer;"
                | "(IZ)Ljava/lang/StringBuilder;"
                | "(IZ)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderSubOp(6)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "reverse",
                "()Ljava/lang/StringBuilder;" | "()Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderSubOp(7)),
            (false, "java/lang/StringBuilder" | "java/lang/StringBuffer", "charAt", "(I)C") => {
                Some(Self::StringBuilderSubOp(8))
            }
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "substring",
                "(I)Ljava/lang/String;",
            ) => Some(Self::StringBuilderSubOp(9)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "substring",
                "(II)Ljava/lang/String;",
            ) => Some(Self::StringBuilderSubOp(10)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "indexOf",
                "(Ljava/lang/String;)I",
            ) => Some(Self::StringBuilderSubOp(11)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "lastIndexOf",
                "(Ljava/lang/String;)I",
            ) => Some(Self::StringBuilderSubOp(12)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "appendCodePoint",
                "(I)Ljava/lang/StringBuilder;" | "(I)Ljava/lang/StringBuffer;",
            ) => Some(Self::StringBuilderSubOp(13)),
            (
                false,
                "java/lang/StringBuilder" | "java/lang/StringBuffer",
                "setCharAt",
                "(IC)V",
            ) => Some(Self::StringBuilderSubOp(14)),
            // SLF4J / Log4j Logger all-arity overloads (including Marker, Message, Supplier, 3..10 Object args)
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger",
                "isDebugEnabled" | "isTraceEnabled",
                "(Lorg/slf4j/Marker;)Z" | "(Lorg/apache/logging/log4j/Marker;)Z",
            ) => Some(Self::LoggerIsEnabledArg(false)),
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger",
                "isInfoEnabled" | "isWarnEnabled" | "isErrorEnabled" | "isFatalEnabled" | "isEnabled",
                "(Lorg/slf4j/Marker;)Z"
                | "(Lorg/apache/logging/log4j/Marker;)Z"
                | "(Lorg/apache/logging/log4j/Level;)Z",
            ) => Some(Self::LoggerIsEnabledArg(true)),
            (
                false,
                "org/slf4j/Logger" | "org/apache/logging/log4j/Logger",
                "trace" | "debug" | "info" | "warn" | "error" | "fatal" | "log",
                desc,
            ) if desc.ends_with(")V") => {
                // Count category-1 reference/int parameters (SLF4J/Log4j overloads take only
                // reference parameters: Marker, Level, String, Object, Message, Supplier, Throwable).
                let params = desc.strip_prefix('(').and_then(|s| s.strip_suffix(")V"))?;
                let mut count: u8 = 1; // receiver
                let mut i = 0;
                let bytes = params.as_bytes();
                let mut ok = true;
                while i < bytes.len() {
                    if bytes[i] == b'[' {
                        i += 1;
                        continue;
                    }
                    if bytes[i] == b'L' {
                        if let Some(rel) = params[i + 1..].find(';') {
                            count = count.saturating_add(1);
                            i += rel + 2;
                            continue;
                        }
                        ok = false;
                        break;
                    }
                    if matches!(bytes[i], b'Z' | b'B' | b'C' | b'S' | b'I' | b'F') {
                        count = count.saturating_add(1);
                        i += 1;
                    } else {
                        ok = false;
                        break;
                    }
                }
                if ok && (2..=12).contains(&count) {
                    Some(Self::LoggerLogN(count))
                } else {
                    None
                }
            }
            // java/math/RoundingMode
            (true, "java/math/RoundingMode", "valueOf", "(Ljava/lang/String;)Ljava/math/RoundingMode;") => {
                Some(Self::RoundingModeOp(0))
            }
            (true, "java/math/RoundingMode", "valueOf", "(I)Ljava/math/RoundingMode;") => {
                Some(Self::RoundingModeOp(1))
            }
            (true, "java/math/RoundingMode", "values", "()[Ljava/math/RoundingMode;") => {
                Some(Self::RoundingModeOp(2))
            }
            (false, "java/math/RoundingMode", "ordinal", "()I") => Some(Self::RoundingModeOp(3)),
            (false, "java/math/RoundingMode", "name" | "toString", "()Ljava/lang/String;") => {
                Some(Self::RoundingModeOp(4))
            }
            // Stream.reduce(U, BiFunction, BinaryOperator)
            (
                false,
                "java/util/stream/Stream",
                "reduce",
                "(Ljava/lang/Object;Ljava/util/function/BiFunction;Ljava/util/function/BinaryOperator;)Ljava/lang/Object;",
            ) => Some(Self::StreamReduce3),
            // Primitive Stream min / max / average + OptionalInt / OptionalLong / OptionalDouble
            (false, "java/util/stream/IntStream", "min", "()Ljava/util/OptionalInt;") => {
                Some(Self::PrimStreamOptOp(0))
            }
            (false, "java/util/stream/IntStream", "max", "()Ljava/util/OptionalInt;") => {
                Some(Self::PrimStreamOptOp(1))
            }
            (false, "java/util/stream/IntStream", "average", "()Ljava/util/OptionalDouble;") => {
                Some(Self::PrimStreamOptOp(2))
            }
            (false, "java/util/stream/LongStream", "min", "()Ljava/util/OptionalLong;") => {
                Some(Self::PrimStreamOptOp(3))
            }
            (false, "java/util/stream/LongStream", "max", "()Ljava/util/OptionalLong;") => {
                Some(Self::PrimStreamOptOp(4))
            }
            (false, "java/util/stream/LongStream", "average", "()Ljava/util/OptionalDouble;") => {
                Some(Self::PrimStreamOptOp(5))
            }
            (false, "java/util/stream/DoubleStream", "min", "()Ljava/util/OptionalDouble;") => {
                Some(Self::PrimStreamOptOp(6))
            }
            (false, "java/util/stream/DoubleStream", "max", "()Ljava/util/OptionalDouble;") => {
                Some(Self::PrimStreamOptOp(7))
            }
            (false, "java/util/stream/DoubleStream", "average", "()Ljava/util/OptionalDouble;") => {
                Some(Self::PrimStreamOptOp(8))
            }
            (
                false,
                "java/util/OptionalInt" | "java/util/OptionalLong" | "java/util/OptionalDouble",
                "isPresent",
                "()Z",
            ) => Some(Self::PrimOptOp(0)),
            (
                false,
                "java/util/OptionalInt" | "java/util/OptionalLong" | "java/util/OptionalDouble",
                "isEmpty",
                "()Z",
            ) => Some(Self::PrimOptOp(1)),
            (false, "java/util/OptionalInt", "getAsInt" | "orElseThrow", "()I") => {
                Some(Self::PrimOptOp(2))
            }
            (false, "java/util/OptionalLong", "getAsLong" | "orElseThrow", "()J") => {
                Some(Self::PrimOptOp(3))
            }
            (false, "java/util/OptionalDouble", "getAsDouble" | "orElseThrow", "()D") => {
                Some(Self::PrimOptOp(4))
            }
            (false, "java/util/OptionalInt", "orElse", "(I)I") => Some(Self::PrimOptOp(5)),
            (false, "java/util/OptionalLong", "orElse", "(J)J") => Some(Self::PrimOptOp(6)),
            (false, "java/util/OptionalDouble", "orElse", "(D)D") => Some(Self::PrimOptOp(7)),
            (
                false,
                "java/util/OptionalInt" | "java/util/OptionalLong" | "java/util/OptionalDouble",
                "ifPresent",
                "(Ljava/util/function/IntConsumer;)V"
                | "(Ljava/util/function/LongConsumer;)V"
                | "(Ljava/util/function/DoubleConsumer;)V",
            ) => Some(Self::PrimOptOp(8)),
            (
                true,
                "java/util/OptionalInt" | "java/util/OptionalLong" | "java/util/OptionalDouble",
                "empty",
                "()Ljava/util/OptionalInt;"
                | "()Ljava/util/OptionalLong;"
                | "()Ljava/util/OptionalDouble;",
            ) => Some(Self::PrimOptOp(9)),
            (true, "java/util/OptionalInt", "of", "(I)Ljava/util/OptionalInt;") => {
                Some(Self::PrimOptOp(10))
            }
            (true, "java/util/OptionalLong", "of", "(J)Ljava/util/OptionalLong;") => {
                Some(Self::PrimOptOp(11))
            }
            (true, "java/util/OptionalDouble", "of", "(D)Ljava/util/OptionalDouble;") => {
                Some(Self::PrimOptOp(12))
            }
            // Read-only Thread.getStackTrace
            (false, "java/lang/Thread", "getStackTrace", "()[Ljava/lang/StackTraceElement;") => {
                Some(Self::ThreadGetStackTrace)
            }
            // Non-reflective Class metadata + opaque closed-pool ClassLoader token
            // (every method on java/lang/ClassLoader itself remains 100% hard-forbidden!)
            (false, "java/lang/Class", "getClassLoader", "()Ljava/lang/ClassLoader;") => {
                Some(Self::ClassGetClassLoader)
            }
            (false, "java/lang/Class", "getModifiers", "()I") => Some(Self::ClassMetaInt(0)),
            (false, "java/lang/Class", "isRecord", "()Z") => Some(Self::ClassMetaInt(1)),
            (false, "java/lang/Class", "isAnonymousClass", "()Z") => Some(Self::ClassMetaInt(2)),
            (false, "java/lang/Class", "isLocalClass", "()Z") => Some(Self::ClassMetaInt(3)),
            (false, "java/lang/Class", "isMemberClass", "()Z") => Some(Self::ClassMetaInt(4)),
            (false, "java/lang/Class", "isSynthetic", "()Z") => Some(Self::ClassMetaInt(5)),
            (false, "java/lang/Class", "isAnnotation", "()Z") => Some(Self::ClassMetaInt(6)),
            (
                false,
                "java/lang/Class",
                "getDeclaringClass" | "getEnclosingClass",
                "()Ljava/lang/Class;",
            ) => Some(Self::ClassGetDeclaringClass),
            (
                true,
                "java/util/ServiceLoader",
                "load",
                "(Ljava/lang/Class;Ljava/lang/ClassLoader;)Ljava/util/ServiceLoader;",
            ) => Some(Self::ServiceLoaderLoad2),
            // Apache Commons Lang3 Validate (pure argument assertions)
            (true, "org/apache/commons/lang3/Validate", "notNull", "(Ljava/lang/Object;)Ljava/lang/Object;") => {
                Some(Self::ValidateCheck(0))
            }
            (
                true,
                "org/apache/commons/lang3/Validate",
                "notNull",
                "(Ljava/lang/Object;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/Object;",
            ) => Some(Self::ValidateCheck(1)),
            (true, "org/apache/commons/lang3/Validate", "isTrue", "(Z)V") => {
                Some(Self::ValidateCheck(2))
            }
            (
                true,
                "org/apache/commons/lang3/Validate",
                "isTrue",
                "(ZLjava/lang/String;[Ljava/lang/Object;)V",
            ) => Some(Self::ValidateCheck(3)),
            (
                true,
                "org/apache/commons/lang3/Validate",
                "isTrue",
                "(ZLjava/lang/String;J)V" | "(ZLjava/lang/String;D)V",
            ) => Some(Self::ValidateCheck(4)),
            (
                true,
                "org/apache/commons/lang3/Validate",
                "notEmpty",
                "([Ljava/lang/Object;)[Ljava/lang/Object;"
                | "(Ljava/util/Collection;)Ljava/util/Collection;"
                | "(Ljava/util/Map;)Ljava/util/Map;"
                | "(Ljava/lang/CharSequence;)Ljava/lang/CharSequence;",
            ) => Some(Self::ValidateCheck(5)),
            (
                true,
                "org/apache/commons/lang3/Validate",
                "notEmpty",
                "([Ljava/lang/Object;Ljava/lang/String;[Ljava/lang/Object;)[Ljava/lang/Object;"
                | "(Ljava/util/Collection;Ljava/lang/String;[Ljava/lang/Object;)Ljava/util/Collection;"
                | "(Ljava/util/Map;Ljava/lang/String;[Ljava/lang/Object;)Ljava/util/Map;"
                | "(Ljava/lang/CharSequence;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/CharSequence;",
            ) => Some(Self::ValidateCheck(6)),
            (
                true,
                "org/apache/commons/lang3/Validate",
                "notBlank",
                "(Ljava/lang/CharSequence;)Ljava/lang/CharSequence;",
            ) => Some(Self::ValidateCheck(7)),
            (
                true,
                "org/apache/commons/lang3/Validate",
                "notBlank",
                "(Ljava/lang/CharSequence;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/CharSequence;",
            ) => Some(Self::ValidateCheck(8)),
            (true, "org/apache/commons/lang3/Validate", "validState", "(Z)V") => {
                Some(Self::ValidateCheck(9))
            }
            (
                true,
                "org/apache/commons/lang3/Validate",
                "validState",
                "(ZLjava/lang/String;[Ljava/lang/Object;)V",
            ) => Some(Self::ValidateCheck(10)),
            (
                true,
                "org/apache/commons/lang3/Validate",
                "inclusiveBetween" | "exclusiveBetween",
                "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Comparable;)V",
            ) => Some(Self::ValidateCheck(11)),
            (true, "org/apache/commons/lang3/Validate", "finite", "(D)V") => {
                Some(Self::ValidateCheck(12))
            }
            (true, "org/apache/commons/lang3/Validate", "notNaN", "(D)V") => {
                Some(Self::ValidateCheck(13))
            }
            (
                true,
                "org/apache/commons/lang3/Validate",
                "noNullElements",
                "([Ljava/lang/Object;)[Ljava/lang/Object;"
                | "(Ljava/lang/Iterable;)Ljava/lang/Iterable;",
            ) => Some(Self::ValidateCheck(14)),
            (
                true,
                "org/apache/commons/lang3/Validate",
                "validIndex",
                "([Ljava/lang/Object;I)[Ljava/lang/Object;"
                | "(Ljava/util/Collection;I)Ljava/util/Collection;"
                | "(Ljava/lang/CharSequence;I)Ljava/lang/CharSequence;",
            ) => Some(Self::ValidateCheck(15)),
            // oshi/util/tuples Pair / Triplet / Quartet / Quintet
            (
                false,
                "oshi/util/tuples/Pair"
                | "oshi/util/tuples/Triplet"
                | "oshi/util/tuples/Quartet"
                | "oshi/util/tuples/Quintet",
                "getA",
                "()Ljava/lang/Object;",
            ) => Some(Self::OshiTupleGet(0)),
            (
                false,
                "oshi/util/tuples/Pair"
                | "oshi/util/tuples/Triplet"
                | "oshi/util/tuples/Quartet"
                | "oshi/util/tuples/Quintet",
                "getB",
                "()Ljava/lang/Object;",
            ) => Some(Self::OshiTupleGet(1)),
            (
                false,
                "oshi/util/tuples/Triplet" | "oshi/util/tuples/Quartet" | "oshi/util/tuples/Quintet",
                "getC",
                "()Ljava/lang/Object;",
            ) => Some(Self::OshiTupleGet(2)),
            (
                false,
                "oshi/util/tuples/Quartet" | "oshi/util/tuples/Quintet",
                "getD",
                "()Ljava/lang/Object;",
            ) => Some(Self::OshiTupleGet(3)),
            (false, "oshi/util/tuples/Quintet", "getE", "()Ljava/lang/Object;") => {
                Some(Self::OshiTupleGet(4))
            }
            // Pure deterministic UTC Calendar / GregorianCalendar / TimeZone
            (true, "java/util/Calendar", "getInstance", "()Ljava/util/Calendar;") => {
                Some(Self::CalendarOp(0))
            }
            (
                true,
                "java/util/Calendar",
                "getInstance",
                "(Ljava/util/TimeZone;)Ljava/util/Calendar;"
                | "(Ljava/util/Locale;)Ljava/util/Calendar;",
            ) => Some(Self::CalendarOp(1)),
            (
                true,
                "java/util/Calendar",
                "getInstance",
                "(Ljava/util/TimeZone;Ljava/util/Locale;)Ljava/util/Calendar;",
            ) => Some(Self::CalendarOp(2)),
            (false, "java/util/Calendar" | "java/util/GregorianCalendar", "get", "(I)I") => {
                Some(Self::CalendarOp(3))
            }
            (false, "java/util/Calendar" | "java/util/GregorianCalendar", "set", "(II)V") => {
                Some(Self::CalendarOp(4))
            }
            (false, "java/util/Calendar" | "java/util/GregorianCalendar", "set", "(III)V") => {
                Some(Self::CalendarOp(5))
            }
            (
                false,
                "java/util/Calendar" | "java/util/GregorianCalendar",
                "setTimeInMillis",
                "(J)V",
            ) => Some(Self::CalendarOp(6)),
            (
                false,
                "java/util/Calendar" | "java/util/GregorianCalendar",
                "getTimeInMillis",
                "()J",
            ) => Some(Self::CalendarOp(7)),
            (
                false,
                "java/util/Calendar" | "java/util/GregorianCalendar",
                "getTime",
                "()Ljava/util/Date;",
            ) => Some(Self::CalendarOp(8)),
            (
                false,
                "java/util/Calendar" | "java/util/GregorianCalendar",
                "setTime",
                "(Ljava/util/Date;)V",
            ) => Some(Self::CalendarOp(9)),
            (true, "java/util/TimeZone", "getDefault", "()Ljava/util/TimeZone;") => {
                Some(Self::CalendarOp(10))
            }
            (true, "java/util/TimeZone", "getTimeZone", "(Ljava/lang/String;)Ljava/util/TimeZone;") => {
                Some(Self::CalendarOp(11))
            }
            (false, "java/util/TimeZone", "getID", "()Ljava/lang/String;") => {
                Some(Self::CalendarOp(12))
            }
            // Capability-free pure in-memory stream / Reader / Writer / PrintWriter / CharsetDecoder/Encoder
            (
                false,
                "java/io/InputStream"
                | "java/io/OutputStream"
                | "java/io/Reader"
                | "java/io/Writer"
                | "java/io/BufferedReader"
                | "java/io/BufferedWriter"
                | "java/io/InputStreamReader"
                | "java/io/OutputStreamWriter"
                | "java/io/BufferedInputStream"
                | "java/io/BufferedOutputStream"
                | "java/io/FilterInputStream"
                | "java/io/FilterOutputStream"
                | "java/io/ByteArrayInputStream"
                | "java/io/ByteArrayOutputStream"
                | "java/io/DataInputStream"
                | "java/io/DataOutputStream"
                | "java/io/StringReader"
                | "java/io/StringWriter"
                | "java/io/PrintWriter"
                | "java/io/PrintStream"
                | "java/io/Closeable"
                | "java/io/Flushable",
                "close" | "flush",
                "()V",
            ) => Some(Self::InMemStreamOp(0)),
            (
                false,
                "java/io/InputStream"
                | "java/io/BufferedInputStream"
                | "java/io/FilterInputStream"
                | "java/io/ByteArrayInputStream"
                | "java/io/DataInputStream"
                | "java/io/Reader"
                | "java/io/BufferedReader"
                | "java/io/InputStreamReader"
                | "java/io/StringReader",
                "read",
                "()I",
            ) => Some(Self::InMemStreamOp(1)),
            (
                false,
                "java/io/InputStream"
                | "java/io/BufferedInputStream"
                | "java/io/FilterInputStream"
                | "java/io/ByteArrayInputStream"
                | "java/io/DataInputStream",
                "read",
                "([B)I",
            ) => Some(Self::InMemStreamOp(2)),
            (
                false,
                "java/io/InputStream"
                | "java/io/BufferedInputStream"
                | "java/io/FilterInputStream"
                | "java/io/ByteArrayInputStream"
                | "java/io/DataInputStream",
                "read" | "readNBytes",
                "([BII)I",
            ) => Some(Self::InMemStreamOp(3)),
            (
                false,
                "java/io/Reader"
                | "java/io/BufferedReader"
                | "java/io/InputStreamReader"
                | "java/io/StringReader",
                "read",
                "([C)I",
            ) => Some(Self::InMemStreamOp(4)),
            (
                false,
                "java/io/Reader"
                | "java/io/BufferedReader"
                | "java/io/InputStreamReader"
                | "java/io/StringReader",
                "read",
                "([CII)I",
            ) => Some(Self::InMemStreamOp(5)),
            (false, "java/io/BufferedReader", "readLine", "()Ljava/lang/String;") => {
                Some(Self::InMemStreamOp(6))
            }
            (
                false,
                "java/io/InputStream"
                | "java/io/BufferedInputStream"
                | "java/io/FilterInputStream"
                | "java/io/ByteArrayInputStream"
                | "java/io/DataInputStream",
                "readAllBytes",
                "()[B",
            ) => Some(Self::InMemStreamOp(7)),
            (
                false,
                "java/io/InputStream"
                | "java/io/BufferedInputStream"
                | "java/io/FilterInputStream"
                | "java/io/ByteArrayInputStream"
                | "java/io/DataInputStream",
                "available",
                "()I",
            ) => Some(Self::InMemStreamOp(8)),
            (
                false,
                "java/io/Reader"
                | "java/io/BufferedReader"
                | "java/io/InputStreamReader"
                | "java/io/StringReader",
                "ready",
                "()Z",
            ) => Some(Self::InMemStreamOp(9)),
            (
                false,
                "java/io/OutputStream"
                | "java/io/BufferedOutputStream"
                | "java/io/FilterOutputStream"
                | "java/io/ByteArrayOutputStream"
                | "java/io/DataOutputStream"
                | "java/io/Writer"
                | "java/io/BufferedWriter"
                | "java/io/OutputStreamWriter"
                | "java/io/StringWriter"
                | "java/io/PrintWriter"
                | "java/io/PrintStream",
                "write",
                "(I)V",
            ) => Some(Self::InMemStreamOp(10)),
            (
                false,
                "java/io/OutputStream"
                | "java/io/BufferedOutputStream"
                | "java/io/FilterOutputStream"
                | "java/io/ByteArrayOutputStream"
                | "java/io/DataOutputStream"
                | "java/io/PrintStream",
                "write",
                "([B)V",
            ) => Some(Self::InMemStreamOp(11)),
            (
                false,
                "java/io/OutputStream"
                | "java/io/BufferedOutputStream"
                | "java/io/FilterOutputStream"
                | "java/io/ByteArrayOutputStream"
                | "java/io/DataOutputStream"
                | "java/io/PrintStream",
                "write",
                "([BII)V",
            ) => Some(Self::InMemStreamOp(12)),
            (
                false,
                "java/io/Writer"
                | "java/io/BufferedWriter"
                | "java/io/OutputStreamWriter"
                | "java/io/StringWriter"
                | "java/io/PrintWriter",
                "write",
                "(Ljava/lang/String;)V",
            ) => Some(Self::InMemStreamOp(13)),
            (
                false,
                "java/io/Writer"
                | "java/io/BufferedWriter"
                | "java/io/OutputStreamWriter"
                | "java/io/StringWriter"
                | "java/io/PrintWriter",
                "write",
                "(Ljava/lang/String;II)V",
            ) => Some(Self::InMemStreamOp(14)),
            (
                false,
                "java/io/Writer"
                | "java/io/BufferedWriter"
                | "java/io/OutputStreamWriter"
                | "java/io/StringWriter"
                | "java/io/PrintWriter",
                "write",
                "([C)V",
            ) => Some(Self::InMemStreamOp(15)),
            (
                false,
                "java/io/Writer"
                | "java/io/BufferedWriter"
                | "java/io/OutputStreamWriter"
                | "java/io/StringWriter"
                | "java/io/PrintWriter",
                "write",
                "([CII)V",
            ) => Some(Self::InMemStreamOp(16)),
            (false, "java/io/BufferedWriter", "newLine", "()V") => Some(Self::InMemStreamOp(17)),
            (false, "java/io/PrintWriter" | "java/io/PrintStream", "println", "()V") => {
                Some(Self::InMemStreamOp(18))
            }
            (
                false,
                "java/io/PrintWriter" | "java/io/PrintStream",
                "print" | "println",
                "(Ljava/lang/String;)V"
                | "(Ljava/lang/Object;)V"
                | "(Z)V"
                | "(C)V"
                | "(I)V"
                | "(F)V"
                | "([C)V",
            ) => Some(Self::InMemStreamOp(19)),
            (
                false,
                "java/io/PrintWriter" | "java/io/PrintStream",
                "print" | "println",
                "(J)V" | "(D)V",
            ) => Some(Self::InMemStreamOp(20)),
            (
                false,
                "java/io/Writer"
                | "java/io/BufferedWriter"
                | "java/io/OutputStreamWriter"
                | "java/io/StringWriter"
                | "java/io/PrintWriter"
                | "java/io/PrintStream",
                "append",
                "(Ljava/lang/CharSequence;)Ljava/io/Writer;"
                | "(C)Ljava/io/Writer;"
                | "(Ljava/lang/CharSequence;)Ljava/io/PrintWriter;"
                | "(C)Ljava/io/PrintWriter;"
                | "(Ljava/lang/CharSequence;)Ljava/io/PrintStream;"
                | "(C)Ljava/io/PrintStream;"
                | "(Ljava/lang/CharSequence;)Ljava/io/StringWriter;"
                | "(C)Ljava/io/StringWriter;",
            ) => Some(Self::InMemStreamOp(21)),
            (
                false,
                "java/io/StringWriter" | "java/io/ByteArrayOutputStream",
                "toString",
                "()Ljava/lang/String;",
            ) => Some(Self::InMemStreamOp(22)),
            (
                false,
                "java/io/InputStream"
                | "java/io/BufferedInputStream"
                | "java/io/ByteArrayInputStream"
                | "java/io/Reader"
                | "java/io/BufferedReader"
                | "java/io/StringReader",
                "skip",
                "(J)J",
            ) => Some(Self::InMemStreamOp(23)),
            (
                false,
                "java/io/InputStream"
                | "java/io/BufferedInputStream"
                | "java/io/ByteArrayInputStream",
                "transferTo",
                "(Ljava/io/OutputStream;)J",
            ) => Some(Self::InMemStreamOp(24)),
            (false, "java/io/BufferedReader", "lines", "()Ljava/util/stream/Stream;") => {
                Some(Self::InMemStreamOp(25))
            }
            (
                false,
                "java/nio/charset/Charset",
                "newDecoder" | "newEncoder",
                "()Ljava/nio/charset/CharsetDecoder;" | "()Ljava/nio/charset/CharsetEncoder;",
            ) => Some(Self::InMemStreamOp(26)),
            (
                false,
                "java/nio/charset/CharsetDecoder" | "java/nio/charset/CharsetEncoder",
                "onMalformedInput" | "onUnmappableCharacter",
                "(Ljava/nio/charset/CodingErrorAction;)Ljava/nio/charset/CharsetDecoder;"
                | "(Ljava/nio/charset/CodingErrorAction;)Ljava/nio/charset/CharsetEncoder;",
            ) => Some(Self::InMemStreamOp(27)),
            (
                false,
                "java/nio/charset/CharsetDecoder",
                "decode",
                "(Ljava/nio/ByteBuffer;)Ljava/nio/CharBuffer;",
            ) => Some(Self::InMemStreamOp(28)),
            (
                false,
                "java/io/PrintWriter" | "java/io/PrintStream",
                "printf" | "format",
                "(Ljava/lang/String;[Ljava/lang/Object;)Ljava/io/PrintWriter;"
                | "(Ljava/lang/String;[Ljava/lang/Object;)Ljava/io/PrintStream;",
            ) => Some(Self::InMemStreamOp(29)),
            // Wave 3: List.replaceAll, Spliterator / StreamSupport, Util.fetchChoiceType,
            // MapCodec.recursive, Apache Commons ArrayUtils
            (
                false,
                "java/util/List"
                | "java/util/ArrayList"
                | "java/util/LinkedList"
                | "java/util/Vector"
                | "java/util/Stack"
                | "java/util/AbstractList"
                | "java/util/concurrent/CopyOnWriteArrayList",
                "replaceAll",
                "(Ljava/util/function/UnaryOperator;)V",
            ) => Some(Self::ListReplaceAll),
            (
                false,
                "java/lang/Iterable"
                | "java/util/Collection"
                | "java/util/List"
                | "java/util/Set"
                | "java/util/SortedSet"
                | "java/util/NavigableSet"
                | "java/util/Queue"
                | "java/util/Deque"
                | "java/util/ArrayList"
                | "java/util/LinkedList"
                | "java/util/HashSet"
                | "java/util/LinkedHashSet"
                | "java/util/TreeSet"
                | "java/util/ArrayDeque"
                | "java/util/Vector"
                | "java/util/Stack"
                | "java/util/AbstractCollection"
                | "java/util/AbstractList"
                | "java/util/AbstractSet"
                | "java/util/concurrent/CopyOnWriteArrayList"
                | "java/util/concurrent/CopyOnWriteArraySet",
                "spliterator",
                "()Ljava/util/Spliterator;",
            ) => Some(Self::CollectionSpliterator),
            (
                true,
                "java/util/stream/StreamSupport",
                "stream",
                "(Ljava/util/Spliterator;Z)Ljava/util/stream/Stream;",
            ) => Some(Self::StreamSupportStream),
            (true, "java/util/Spliterators", "emptySpliterator", "()Ljava/util/Spliterator;") => {
                Some(Self::SpliteratorsEmpty)
            }
            (
                true,
                "java/util/Spliterators",
                "spliteratorUnknownSize",
                "(Ljava/util/Iterator;I)Ljava/util/Spliterator;",
            ) => Some(Self::SpliteratorsFromIter),
            (
                true,
                "net/minecraft/Util",
                "fetchChoiceType",
                "(Lcom/mojang/datafixers/DSL$TypeReference;Ljava/lang/String;)Lcom/mojang/datafixers/types/Type;",
            ) => Some(Self::UtilFetchChoiceType),
            (
                true,
                "com/mojang/serialization/MapCodec",
                "recursive",
                "(Ljava/lang/String;Ljava/util/function/Function;)Lcom/mojang/serialization/MapCodec;",
            ) => Some(Self::MapCodecRecursive),
            // org/apache/commons/lang3/ArrayUtils (bounded pure array ops)
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "add",
                "([Ljava/lang/Object;Ljava/lang/Object;)[Ljava/lang/Object;"
                | "([II)[I"
                | "([BB)[B"
                | "([SS)[S"
                | "([CC)[C"
                | "([ZZ)[Z"
                | "([FF)[F",
            ) => Some(Self::ArrayUtilsOp(0)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "add",
                "([JJ)[J" | "([DD)[D",
            ) => Some(Self::ArrayUtilsOp(1)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "addAll",
                "([Ljava/lang/Object;[Ljava/lang/Object;)[Ljava/lang/Object;"
                | "([I[I)[I"
                | "([B[B)[B"
                | "([S[S)[S"
                | "([C[C)[C"
                | "([Z[Z)[Z"
                | "([F[F)[F"
                | "([J[J)[J"
                | "([D[D)[D",
            ) => Some(Self::ArrayUtilsOp(2)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "indexOf",
                "([Ljava/lang/Object;Ljava/lang/Object;)I"
                | "([II)I"
                | "([BB)I"
                | "([SS)I"
                | "([CC)I"
                | "([ZZ)I"
                | "([FF)I",
            ) => Some(Self::ArrayUtilsOp(3)),
            (
                true,
                "org/apache/commons/lang3/ArrayUtils",
                "indexOf",
                "([JJ)I" | "([DD)I",
            ) => Some(Self::ArrayUtilsOp(4)),
            _ => Self::resolve_waves(is_static, class, name, descriptor),
        }
    }
}
