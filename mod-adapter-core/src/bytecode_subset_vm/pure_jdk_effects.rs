// SPDX-License-Identifier: LGPL-3.0-or-later
//! `PureJdkOp` stack effects: the (pop, push) contract the verifier proves against.

use super::*;

impl PureJdkOp {
    pub(super) fn stack_effect(self) -> (usize, i32) {
        match self {
            // 0 args -> 1 slot
            Self::CollectionsEmptyList
            | Self::CollectionsEmptySet
            | Self::CollectionsEmptyMap
            | Self::OptionalEmpty
            | Self::StreamEmpty
            | Self::IntStreamEmpty
            | Self::CollectorsToList
            | Self::CollectorsToUnmodifiableList
            | Self::CollectorsToSet
            | Self::CollectorsToUnmodifiableSet
            | Self::CollectorsJoining0
            | Self::CollectorsCounting
            | Self::ComparatorNaturalOrder
            | Self::ComparatorReverseOrder
            | Self::Log4jGetLogger0
            | Self::LogUtilsGetLogger
            | Self::GuavaNewList0(_)
            | Self::GuavaNewSet0(_)
            | Self::GuavaNewMap0(_)
            | Self::ConcurrentHashMapNewKeySet0
            | Self::FunctionIdentity(_)
            | Self::DatagenIsRunning
            | Self::StackWalkerGetInstance
            | Self::CacheBuilderNewBuilder => (0, 1),
            Self::UtilGetMillis => (0, 2),
            Self::ListOf(n) | Self::SetOf(n) | Self::EnumSetOf(n) => {
                (usize::from(n), 1 - i32::from(n))
            }
            Self::MapOfPairs(p) => {
                let n = usize::from(p) * 2;
                (n, 1 - n as i32)
            }
            Self::CodecInstanceGroup(n) => (usize::from(n) + 1, -(i32::from(n))),
            // 1 slot -> 0 slots
            Self::CollectionClear
            | Self::IteratorRemove
            | Self::CollectionsReverse
            | Self::KotlinCheckNotNull1
            | Self::CallbackInfoCancel
            | Self::ThreadLocalRemove
            | Self::RefClear
            | Self::CacheInvalidateAll0
            | Self::CacheCleanUp => (1, -1),
            // 2 slots -> 0 slots
            Self::KotlinCheckNotNull
            | Self::MapPutAll
            | Self::StringBuilderSetLength
            | Self::ArraysFillInt
            | Self::ArraysFillObj
            | Self::IterableForEach
            | Self::StreamForEach
            | Self::IntStreamForEach
            | Self::OptionalIfPresent
            | Self::ListSort
            | Self::MapForEach
            | Self::LoggerLog1
            | Self::CallbackInfoSetReturnValue
            | Self::KotlinLambdaSuperInit
            | Self::ThreadLocalSet
            | Self::ListAddFirst
            | Self::ListAddLast
            | Self::CachePutAll
            | Self::CacheInvalidate
            | Self::CacheInvalidateAll1 => (2, -2),
            // 3 slots -> 0 slots
            Self::ListAddAt
            | Self::OptionalIfPresentOrElse
            | Self::LoggerLog2
            | Self::CachePut => (3, -3),
            // 4 slots -> 0 slots
            Self::LoggerLog3 => (4, -4),
            // 1 slot -> 1 slot
            Self::ObjectsRequireNonNull
            | Self::ObjectsIsNull
            | Self::ObjectsNonNull
            | Self::ObjectsHashCode
            | Self::ObjectsToString
            | Self::ObjectHashCode
            | Self::ObjectToString
            | Self::ObjectGetClass
            | Self::ClassGetName
            | Self::ClassGetSimpleName
            | Self::ClassIsEnum
            | Self::ClassIsPrimitive
            | Self::ClassGetEnumConstants
            | Self::EnumSetNoneOf
            | Self::EnumSetAllOf
            | Self::EnumSetCopyOf
            | Self::EnumSetComplementOf
            | Self::CollectionStream
            | Self::StreamOf1
            | Self::StreamOfArray
            | Self::StreamOfNullable
            | Self::ArraysStreamObj
            | Self::ArraysStreamInt
            | Self::IntStreamOfArray
            | Self::StreamDistinct
            | Self::StreamSorted0
            | Self::StreamToList
            | Self::StreamFindFirst
            | Self::StreamToArray0
            | Self::IntStreamBoxed
            | Self::IntStreamSum
            | Self::IntStreamToArray
            | Self::CollectorsJoining1
            | Self::ComparatorComparing
            | Self::ComparatorComparingInt
            | Self::ComparatorReversed
            | Self::OptionalOrElseThrow0
            | Self::OptionalStream
            | Self::Slf4jGetLogger
            | Self::Log4jGetLogger1
            | Self::LoggerIsEnabled(_)
            | Self::CallbackInfoIsCancelled
            | Self::CallbackInfoIsCancellable
            | Self::CallbackInfoGetId
            | Self::CallbackInfoGetReturnValue
            | Self::CallbackInfoGetReturnValueBool
            | Self::CallbackInfoGetReturnValueInt
            | Self::CallbackInfoGetReturnValueFloat
            | Self::DataResultSuccess
            | Self::DataResultError
            | Self::DataResultIsSuccess
            | Self::DataResultIsError
            | Self::DataResultResult
            | Self::DataResultErrorOpt
            | Self::DataResultGetOrThrow0
            | Self::CodecListOf
            | Self::CodecUnit
            | Self::CodecCodec
            | Self::RecordCodecBuilderCreate
            | Self::RecordCodecBuilderMapCodec
            | Self::BoxBoolean
            | Self::UnboxBoolean
            | Self::BooleanParseBoolean
            | Self::BoxByte
            | Self::UnboxByte
            | Self::BoxShort
            | Self::UnboxShort
            | Self::BoxChar
            | Self::UnboxChar
            | Self::BoxInt
            | Self::UnboxInt
            | Self::IntParseInt
            | Self::IntToString
            | Self::BoxFloat
            | Self::UnboxFloat
            | Self::FloatIsNaN
            | Self::FloatIsFinite
            | Self::FloatParseFloat
            | Self::StringLength
            | Self::StringIsEmpty
            | Self::StringToLowerCase
            | Self::StringToUpperCase
            | Self::StringTrim
            | Self::StringStrip
            | Self::StringHashCode
            | Self::StringToString
            | Self::CollectionSize
            | Self::CollectionIsEmpty
            | Self::IterableIterator
            | Self::CollectionToArray
            | Self::ListOfArray
            | Self::ListCopyOf
            | Self::IteratorHasNext
            | Self::IteratorNext
            | Self::MapKeySet
            | Self::MapValues
            | Self::MapEntrySet
            | Self::MapCopyOf
            | Self::MapEntryGetKey
            | Self::MapEntryGetValue
            | Self::SetOfArray
            | Self::SetCopyOf
            | Self::CollectionsSingletonList
            | Self::CollectionsSingleton
            | Self::CollectionsUnmodifiableCopy
            | Self::ArraysAsList
            | Self::StringBuilderToString
            | Self::StringBuilderLength
            | Self::StringBuilderIsEmpty
            | Self::OptionalOf
            | Self::OptionalOfNullable
            | Self::OptionalIsPresent
            | Self::OptionalIsEmpty
            | Self::OptionalGet
            | Self::EnumName
            | Self::EnumOrdinal
            | Self::ThrowableGetMessage
            | Self::ThrowableGetCause
            | Self::GuavaNewListCapacity
            | Self::GuavaNewListArray
            | Self::GuavaNewListIterable
            | Self::GuavaNewSetArray
            | Self::GuavaNewSetIterable
            | Self::GuavaNewMapCapacity
            | Self::JulGetLogger
            | Self::LoggerGetName
            | Self::UtilMakeSupplier
            | Self::ThreadLocalWithInitial
            | Self::ThreadLocalGet
            | Self::RefGet
            | Self::ConcurrentHashMapNewKeySet1
            | Self::PredicateNegate
            | Self::PredicateNot
            | Self::ListGetFirst
            | Self::ListGetLast
            | Self::ListRemoveFirst
            | Self::ListRemoveLast
            | Self::ListReversed
            | Self::UtilCreateIndexLookup
            | Self::DurationGetNano
            | Self::DurationIsZero
            | Self::DurationIsNegative
            | Self::UtilAllOf
            | Self::UtilAnyOf
            | Self::DurationToString
            | Self::MathContextGetPrecision
            | Self::MathContextGetRoundingMode
            | Self::Slf4jGetMarker
            | Self::Slf4jMarkerGetName
            | Self::StringEscapeJava
            | Self::StringUnescapeJava
            | Self::NettyAttributeKeyValueOf1
            | Self::NettyAttributeKeyName
            | Self::NettyAttributeKeyId
            | Self::StackWalkerGetInstanceOption
            | Self::StackWalkerGetInstanceSet
            | Self::StackWalkerGetCallerClass
            | Self::ServiceLoaderLoad
            | Self::ServiceLoaderFindFirst
            | Self::ServiceLoaderIterator
            | Self::ServiceLoaderStream
            | Self::ServiceLoaderProviderGet
            | Self::ServiceLoaderProviderType
            | Self::MapOfEntries
            | Self::CacheBuilderConfigNoop0
            | Self::CacheBuilderBuild0
            | Self::CacheLoaderFrom
            | Self::CacheAsMap
            | Self::StringValueOf(
                StringConcatArg::Boolean
                | StringConcatArg::Char
                | StringConcatArg::Int
                | StringConcatArg::Float
                | StringConcatArg::Ref
                | StringConcatArg::Byte
                | StringConcatArg::Short
                | StringConcatArg::String,
            ) => (1, 0),
            // 1 slot -> 2 slots
            Self::UnboxLong
            | Self::UnboxDouble
            | Self::LongParseLong
            | Self::DoubleParseDouble
            | Self::StreamCount
            | Self::IntStreamCount
            | Self::CallbackInfoGetReturnValueLong
            | Self::CallbackInfoGetReturnValueDouble
            | Self::DurationToUnit(_)
            | Self::CacheSize => (1, 1),
            // 2 slots -> 1 slot
            Self::ObjectsRequireNonNullMsg
            | Self::ObjectsEquals
            | Self::ObjectsToStringDefault
            | Self::ObjectEquals
            | Self::JulIsLoggable
            | Self::UtilMakeConsumer
            | Self::UtilMakeDescriptionId
            | Self::UtilCopyAndAdd
            | Self::PredicateAnd
            | Self::PredicateOr
            | Self::FunctionAndThen
            | Self::FunctionCompose
            | Self::ConsumerAndThen
            | Self::ListOfferFirst
            | Self::ListOfferLast
            | Self::UtilFixedSizeList
            | Self::UtilFixedSizeIntStream
            | Self::DurationOfUnit(_)
            | Self::IntCompare
            | Self::FloatCompare
            | Self::StringEquals
            | Self::StringEqualsIgnoreCase
            | Self::StringStartsWith
            | Self::StringEndsWith
            | Self::StringContains
            | Self::StringConcat
            | Self::StringSubstring1
            | Self::StringCharAt
            | Self::StringIndexOfChar
            | Self::StringIndexOfStr
            | Self::StringLastIndexOfChar
            | Self::StringLastIndexOfStr
            | Self::StringCompareTo
            | Self::StringFormat2
            | Self::StringFormatted
            | Self::StringToLowerCaseLocale
            | Self::StringToUpperCaseLocale
            | Self::ClassIsInstance
            | Self::ClassCast
            | Self::ClassIsAssignableFrom
            | Self::EnumValueOf
            | Self::EnumSetOfVarargs
            | Self::StreamConcat
            | Self::IntStreamRange
            | Self::IntStreamRangeClosed
            | Self::StreamMap
            | Self::StreamFilter
            | Self::StreamFlatMap
            | Self::StreamPeek
            | Self::StreamSorted1
            | Self::StreamMapToInt
            | Self::StreamCollect
            | Self::StreamAnyMatch
            | Self::StreamAllMatch
            | Self::StreamNoneMatch
            | Self::StreamToArrayTyped
            | Self::StreamReduce1
            | Self::StreamMinMax(_)
            | Self::IntStreamMap
            | Self::IntStreamFilter
            | Self::IntStreamMapToObj
            | Self::IntStreamAnyMatch
            | Self::IntStreamAllMatch
            | Self::IntStreamNoneMatch
            | Self::CollectorsToMap2
            | Self::OptionalMap
            | Self::OptionalFilter
            | Self::OptionalFlatMap
            | Self::OptionalOrElseGet
            | Self::OptionalOrElseThrow1
            | Self::CollectionRemoveIf
            | Self::DataResultGetOrThrow1
            | Self::DataResultMap
            | Self::DataResultFlatMap
            | Self::DataResultPromotePartial
            | Self::CodecFieldOf
            | Self::CodecOptionalFieldOf1
            | Self::CodecForGetter
            | Self::CollectionAdd
            | Self::CollectionAddAll
            | Self::ListGet
            | Self::ListRemoveIndex
            | Self::CollectionRemoveObj
            | Self::CollectionContains
            | Self::ListIndexOf
            | Self::ListLastIndexOf
            | Self::CollectionToArrayTyped
            | Self::CollectionToArrayGen
            | Self::MapEntry
            | Self::NettyAttributeKeyValueOf2
            | Self::CodecValidate
            | Self::CacheBuilderConfigNoop1
            | Self::CacheBuilderBuild1
            | Self::CacheGetIfPresent
            | Self::CacheLoadingGet
            | Self::MapGet
            | Self::MapRemove
            | Self::MapContainsKey
            | Self::MapContainsValue
            | Self::CollectionsSingletonMap
            | Self::ArraysCopyOfRef
            | Self::ArraysCopyOfInt
            | Self::ArraysEqualsInt
            | Self::ArraysEqualsObj
            | Self::OptionalOrElse
            | Self::EnumCompareTo
            | Self::BoxLong
            | Self::BoxDouble
            | Self::LongToString
            | Self::DoubleIsNaN
            | Self::DoubleIsFinite
            | Self::StringValueOf(StringConcatArg::Long | StringConcatArg::Double)
            | Self::StringBuilderAppend(
                StringConcatArg::Boolean
                | StringConcatArg::Char
                | StringConcatArg::Int
                | StringConcatArg::Float
                | StringConcatArg::Ref
                | StringConcatArg::Byte
                | StringConcatArg::Short
                | StringConcatArg::String,
            ) => (2, -1),
            // 3 slots -> 1 slot
            Self::StringSubstring2
            | Self::StringReplaceChar
            | Self::StringReplaceSeq
            | Self::StringFormatLocale
            | Self::ListSet
            | Self::ListSubList
            | Self::MapPut
            | Self::MapPutIfAbsent
            | Self::MapGetOrDefault
            | Self::MapComputeIfAbsent
            | Self::StreamLimit
            | Self::StreamSkip
            | Self::StreamReduce2
            | Self::CollectorsJoining3
            | Self::CollectorsToMap3
            | Self::CodecOptionalFieldOf2
            | Self::CodecXmap
            | Self::CodecProductsApply
            | Self::Matrix4fGetRowColumn
            | Self::Matrix4fGetColRow
            | Self::CacheBuilderConfigNoopLong
            | Self::CacheGetWithCallable
            | Self::StringBuilderAppend(StringConcatArg::Long | StringConcatArg::Double) => (3, -2),
            // 4 slots -> 1 slot
            Self::LongCompare
            | Self::DoubleCompare
            | Self::MapMerge
            | Self::DurationOfSeconds2
            | Self::Matrix4fSetRowColumn
            | Self::Matrix4fSetColRow
            | Self::CacheBuilderConfigNoopLongUnit => (4, -3),
            // 3 slots -> 2 slots
            Self::TimeUnitToUnit(_) => (3, -1),
            // 4 slots -> 2 slots
            Self::TimeUnitConvert => (4, -2),
            Self::JomlMath(op) => op.stack_effect(),
            Self::RuntimeStd(op) => op.stack_effect(),
            Self::Ext(ext) => ext.stack_effect(),
        }
    }

    pub(super) fn elem_effect(self) -> (usize, i32) {
        match self {
            Self::CollectionsEmptyList
            | Self::CollectionsEmptySet
            | Self::CollectionsEmptyMap
            | Self::OptionalEmpty
            | Self::StreamEmpty
            | Self::IntStreamEmpty
            | Self::CollectorsToList
            | Self::CollectorsToUnmodifiableList
            | Self::CollectorsToSet
            | Self::CollectorsToUnmodifiableSet
            | Self::CollectorsJoining0
            | Self::CollectorsCounting
            | Self::ComparatorNaturalOrder
            | Self::ComparatorReverseOrder
            | Self::Log4jGetLogger0
            | Self::LogUtilsGetLogger
            | Self::GuavaNewList0(_)
            | Self::GuavaNewSet0(_)
            | Self::GuavaNewMap0(_)
            | Self::ConcurrentHashMapNewKeySet0
            | Self::FunctionIdentity(_)
            | Self::DatagenIsRunning
            | Self::UtilGetMillis
            | Self::StackWalkerGetInstance
            | Self::CacheBuilderNewBuilder => (0, 1),
            Self::ListOf(n) | Self::SetOf(n) | Self::EnumSetOf(n) => {
                (usize::from(n), 1 - i32::from(n))
            }
            Self::MapOfPairs(p) => {
                let n = usize::from(p) * 2;
                (n, 1 - n as i32)
            }
            Self::CodecInstanceGroup(n) => (usize::from(n) + 1, -(i32::from(n))),
            Self::CollectionClear
            | Self::IteratorRemove
            | Self::CollectionsReverse
            | Self::KotlinCheckNotNull1
            | Self::CallbackInfoCancel
            | Self::ThreadLocalRemove
            | Self::RefClear
            | Self::CacheInvalidateAll0
            | Self::CacheCleanUp => (1, -1),
            Self::KotlinCheckNotNull
            | Self::MapPutAll
            | Self::StringBuilderSetLength
            | Self::ArraysFillInt
            | Self::ArraysFillObj
            | Self::IterableForEach
            | Self::StreamForEach
            | Self::IntStreamForEach
            | Self::OptionalIfPresent
            | Self::ListSort
            | Self::MapForEach
            | Self::LoggerLog1
            | Self::CallbackInfoSetReturnValue
            | Self::KotlinLambdaSuperInit
            | Self::ThreadLocalSet
            | Self::ListAddFirst
            | Self::ListAddLast
            | Self::CachePutAll
            | Self::CacheInvalidate
            | Self::CacheInvalidateAll1 => (2, -2),
            Self::ListAddAt
            | Self::OptionalIfPresentOrElse
            | Self::LoggerLog2
            | Self::CachePut => (3, -3),
            Self::LoggerLog3 => (4, -4),
            Self::MapMerge | Self::Matrix4fSetRowColumn | Self::Matrix4fSetColRow => (4, -3),
            Self::StringSubstring2
            | Self::StringReplaceChar
            | Self::StringReplaceSeq
            | Self::StringFormatLocale
            | Self::ListSet
            | Self::ListSubList
            | Self::MapPut
            | Self::MapPutIfAbsent
            | Self::Matrix4fGetRowColumn
            | Self::Matrix4fGetColRow
            | Self::MapGetOrDefault
            | Self::MapComputeIfAbsent
            | Self::StreamReduce2
            | Self::CollectorsJoining3
            | Self::CollectorsToMap3
            | Self::CodecOptionalFieldOf2
            | Self::CodecXmap
            | Self::CodecProductsApply
            | Self::TimeUnitConvert
            | Self::CacheBuilderConfigNoopLongUnit
            | Self::CacheGetWithCallable => (3, -2),
            Self::ObjectsRequireNonNullMsg
            | Self::CacheBuilderConfigNoopLong
            | Self::ObjectsEquals
            | Self::ObjectsToStringDefault
            | Self::ObjectEquals
            | Self::JulIsLoggable
            | Self::UtilMakeConsumer
            | Self::UtilMakeDescriptionId
            | Self::UtilCopyAndAdd
            | Self::PredicateAnd
            | Self::PredicateOr
            | Self::FunctionAndThen
            | Self::FunctionCompose
            | Self::ConsumerAndThen
            | Self::ListOfferFirst
            | Self::ListOfferLast
            | Self::UtilFixedSizeList
            | Self::UtilFixedSizeIntStream
            | Self::DurationOfSeconds2
            | Self::TimeUnitToUnit(_)
            | Self::IntCompare
            | Self::LongCompare
            | Self::FloatCompare
            | Self::DoubleCompare
            | Self::StringEquals
            | Self::StringEqualsIgnoreCase
            | Self::StringStartsWith
            | Self::StringEndsWith
            | Self::StringContains
            | Self::StringConcat
            | Self::StringSubstring1
            | Self::StringCharAt
            | Self::StringIndexOfChar
            | Self::StringIndexOfStr
            | Self::StringLastIndexOfChar
            | Self::StringLastIndexOfStr
            | Self::StringCompareTo
            | Self::StringFormat2
            | Self::StringFormatted
            | Self::StringToLowerCaseLocale
            | Self::StringToUpperCaseLocale
            | Self::ClassIsInstance
            | Self::ClassCast
            | Self::ClassIsAssignableFrom
            | Self::EnumValueOf
            | Self::EnumSetOfVarargs
            | Self::StreamConcat
            | Self::IntStreamRange
            | Self::IntStreamRangeClosed
            | Self::StreamMap
            | Self::StreamFilter
            | Self::StreamFlatMap
            | Self::StreamPeek
            | Self::StreamLimit
            | Self::StreamSkip
            | Self::StreamSorted1
            | Self::StreamMapToInt
            | Self::StreamCollect
            | Self::StreamAnyMatch
            | Self::StreamAllMatch
            | Self::StreamNoneMatch
            | Self::StreamToArrayTyped
            | Self::StreamReduce1
            | Self::StreamMinMax(_)
            | Self::IntStreamMap
            | Self::IntStreamFilter
            | Self::IntStreamMapToObj
            | Self::IntStreamAnyMatch
            | Self::IntStreamAllMatch
            | Self::IntStreamNoneMatch
            | Self::CollectorsToMap2
            | Self::OptionalMap
            | Self::OptionalFilter
            | Self::OptionalFlatMap
            | Self::OptionalOrElseGet
            | Self::OptionalOrElseThrow1
            | Self::CollectionRemoveIf
            | Self::DataResultGetOrThrow1
            | Self::DataResultMap
            | Self::DataResultFlatMap
            | Self::DataResultPromotePartial
            | Self::CodecFieldOf
            | Self::CodecOptionalFieldOf1
            | Self::CodecForGetter
            | Self::CollectionAdd
            | Self::CollectionAddAll
            | Self::ListGet
            | Self::ListRemoveIndex
            | Self::CollectionRemoveObj
            | Self::CollectionContains
            | Self::ListIndexOf
            | Self::ListLastIndexOf
            | Self::CollectionToArrayTyped
            | Self::CollectionToArrayGen
            | Self::MapEntry
            | Self::NettyAttributeKeyValueOf2
            | Self::CodecValidate
            | Self::CacheBuilderConfigNoop1
            | Self::CacheBuilderBuild1
            | Self::CacheGetIfPresent
            | Self::CacheLoadingGet
            | Self::MapGet
            | Self::MapRemove
            | Self::MapContainsKey
            | Self::MapContainsValue
            | Self::CollectionsSingletonMap
            | Self::ArraysCopyOfRef
            | Self::ArraysCopyOfInt
            | Self::ArraysEqualsInt
            | Self::ArraysEqualsObj
            | Self::StringBuilderAppend(_)
            | Self::OptionalOrElse
            | Self::EnumCompareTo => (2, -1),
            Self::JomlMath(op) => op.elem_effect(),
            Self::RuntimeStd(op) => op.elem_effect(),
            Self::Ext(ext) => ext.elem_effect(),
            _ => (1, 0),
        }
    }
}
