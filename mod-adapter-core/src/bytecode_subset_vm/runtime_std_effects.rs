// SPDX-License-Identifier: LGPL-3.0-or-later
//! `RuntimeStdOp` stack effects: the (pop, push) contract the verifier proves against for the
//! runtime-standard families.

use super::*;

impl RuntimeStdOp {
    pub(super) fn stack_effect(self) -> (usize, i32) {
        match self {
            // Dynamic-arity logger void calls (N category-1 slots -> 0 slots)
            Self::LoggerLogN(n) => (usize::from(n), -i32::from(n)),
            // 0 slots -> 1 slot
            Self::LongStreamEmpty
            | Self::DoubleStreamEmpty
            | Self::HashBiMapCreate0
            | Self::ImmutableBiMapOf0
            | Self::ThreadCurrentThread
            | Self::NumberFormatGetInstance
            | Self::UnpooledBuffer0
            | Self::RoundingModeOp(2)
            | Self::PrimOptOp(9)
            | Self::CalendarOp(0)
            | Self::CalendarOp(10)
            | Self::SpliteratorsEmpty
            | Self::RuntimeGetRuntime
            | Self::BreakIteratorOp(0)
            | Self::BreakIteratorOp(2)
            | Self::BreakIteratorOp(4)
            | Self::BreakIteratorOp(6)
            | Self::StreamWave4Op(0)
            | Self::MapEntryWave5Op(0)
            | Self::MapEntryWave5Op(1)
            | Self::Slf4jLevelOp(0)
            | Self::GuavaBuilderOp(0)
            | Self::GuavaBuilderOp(2)
            | Self::GuavaBuilderOp(4)
            | Self::Log4jLevelOp(0)
            | Self::JavaTimeOp(0)
            | Self::MonthChronoOp(3)
            | Self::MonthChronoOp(8) => (0, 1),
            // 1 slot -> 0 slots
            Self::UtilLogAndPause1
            | Self::LockLock
            | Self::LockUnlock
            | Self::ThrowablePrintStackTrace
            | Self::ValidateCheck(2)
            | Self::ValidateCheck(9)
            | Self::InMemStreamOp(0)
            | Self::InMemStreamOp(17)
            | Self::InMemStreamOp(18)
            | Self::ArrayUtilsOp(11)
            | Self::ThreadLocalOp(3)
            | Self::CollectionExtraOp(2)
            | Self::KotlinThrowUninitProp
            | Self::Wave6StreamIterOp(0)
            | Self::ObservableOp(1)
            | Self::Crc32Op(4) => (1, -1),
            // 2 slots -> 0 slots
            Self::LongStreamForEach
            | Self::DoubleStreamForEach
            | Self::UtilLogAndPause2
            | Self::DecimalFormatSetInt
            | Self::PrimOptOp(8)
            | Self::ValidateCheck(12)
            | Self::ValidateCheck(13)
            | Self::CalendarOp(9)
            | Self::InMemStreamOp(10)
            | Self::InMemStreamOp(11)
            | Self::InMemStreamOp(13)
            | Self::InMemStreamOp(15)
            | Self::InMemStreamOp(19)
            | Self::ListReplaceAll
            | Self::BreakIteratorOp(8)
            | Self::UtilWave4Op(0)
            | Self::ThreadLocalOp(2)
            | Self::CollectionExtraOp(3)
            | Self::CollectionExtraOp(4)
            | Self::CollectionExtraOp(5)
            | Self::StreamWave4Op(2)
            | Self::ThrowableSetStackTrace
            | Self::CollectionWave5Op(1)
            | Self::DistExecutorRunWhenOn
            | Self::Wave6StreamIterOp(1)
            | Self::ObservableOp(0)
            | Self::ObservableOp(3)
            | Self::PropertiesLoad
            | Self::KotlinAddSuppressed(1)
            | Self::ServiceLoaderForEach
            | Self::PointOp(5)
            | Self::Crc32Op(0)
            | Self::Crc32Op(1) => (2, -2),
            // 3 slots -> 0 slots
            Self::ValidateCheck(3)
            | Self::ValidateCheck(10)
            | Self::ValidateCheck(11)
            | Self::CalendarOp(4)
            | Self::CalendarOp(6)
            | Self::InMemStreamOp(20)
            | Self::StringBuilderSubOp(14)
            | Self::AtomicDoubleOp(1)
            | Self::KotlinAddSuppressed(0)
            | Self::PointOp(2)
            | Self::PointOp(3)
            | Self::PointOp(4)
            | Self::GsonToJsonAppendable
            | Self::StampedLockOp(4) => (3, -3),
            // 4 slots -> 0 slots
            Self::ValidateCheck(4)
            | Self::CalendarOp(5)
            | Self::InMemStreamOp(12)
            | Self::InMemStreamOp(14)
            | Self::InMemStreamOp(16)
            | Self::ObfReflSetPrivateValue
            | Self::Crc32Op(2) => (4, -4),
            // 5 slots -> 1 slot (recv + 2 doubles -> boolean, or 5 refs -> ref)
            Self::AtomicDoubleOp(5) | Self::CollectorOf5 => (5, -4),
            // 1 slot -> 2 slots (long / double return)
            Self::LongStreamSum
            | Self::LongStreamCount
            | Self::DoubleStreamSum
            | Self::DoubleStreamCount
            | Self::ThreadGetId
            | Self::DateGetTime
            | Self::PrimOptOp(3)
            | Self::PrimOptOp(4)
            | Self::CalendarOp(7)
            | Self::RuntimeMemory(_)
            | Self::AtomicDoubleOp(0)
            | Self::AtomicDoubleOp(7)
            | Self::JavaTimeOp(5)
            | Self::PointOp(0)
            | Self::PointOp(1)
            | Self::Crc32Op(3)
            | Self::StampedLockOp(0)
            | Self::StampedLockOp(2)
            | Self::StampedLockOp(3) => (1, 1),
            // 2 slots -> 2 slots (recv + ref -> long)
            Self::InMemStreamOp(24) | Self::TemporalAmountOp(1) => (2, 0),
            // 3 slots -> 2 slots (recv + long/double -> long/double)
            Self::PrimOptOp(6)
            | Self::PrimOptOp(7)
            | Self::InMemStreamOp(23)
            | Self::AtomicDoubleOp(2)
            | Self::AtomicDoubleOp(3)
            | Self::AtomicDoubleOp(4)
            | Self::StampedLockOp(9)
            | Self::StampedLockOp(10)
            | Self::StampedLockOp(11) => (3, -1),
            // 2 slots -> 1 slot (single long/double arg -> ref)
            Self::LongStreamOf1
            | Self::DoubleStreamOf1
            | Self::PrimOptOp(11)
            | Self::PrimOptOp(12)
            | Self::JavaTimeOp(2) => (2, -1),
            // 3 slots -> 1 slot (recv + long/double arg -> ref)
            Self::GsonBuilderConfigDouble
            | Self::LongStreamLimit
            | Self::LongStreamSkip
            | Self::DoubleStreamLimit
            | Self::DoubleStreamSkip
            | Self::DecimalFormatFormatDouble
            | Self::DecimalFormatFormatLong
            | Self::StampedLockOp(1) => (3, -2),
            // 4 slots -> 1 slot (2 longs -> ref, or 4 category-1 args -> ref)
            Self::LongStreamRange(_)
            | Self::CollectorsToMap4
            | Self::ColorRgbToHsb
            | Self::StreamReduce3
            | Self::StringBuilderSubOp(0)
            | Self::StringBuilderSubOp(2)
            | Self::StringBuilderSubOp(5)
            | Self::InMemStreamOp(3)
            | Self::InMemStreamOp(5)
            | Self::StreamWave5Op(2)
            | Self::CollectorOf4 => (4, -3),
            // 3 slots -> 1 slot (3 category-1 args -> ref/int)
            Self::GsonBuilderConfigInt2
            | Self::GsonBuilderRegisterAdapter
            | Self::GsonFromJson
            | Self::GsonToJsonTyped
            | Self::GsonHelperFromJson
            | Self::CfThenCombine
            | Self::BiMapForcePut
            | Self::UtilCopyAndPut
            | Self::Wave6StreamIterOp(4)
            | Self::MapCompute
            | Self::Log4jNewMessageVarargs
            | Self::ColorHsbToRgb
            | Self::ColorGetHsbColor
            | Self::ListAddAllAt
            | Self::StringBuilderSubOp(3)
            | Self::StringBuilderSubOp(6)
            | Self::StringBuilderSubOp(10)
            | Self::ValidateCheck(1)
            | Self::ValidateCheck(6)
            | Self::ValidateCheck(8)
            | Self::InMemStreamOp(29)
            | Self::ArrayUtilsOp(1)
            | Self::ArrayUtilsOp(4)
            | Self::ArrayUtilsOp(6)
            | Self::ArrayUtilsOp(9)
            | Self::ArrayUtilsOp(10)
            | Self::PathOp(14)
            | Self::ObfReflGetPrivateValue
            | Self::ResourceBundleOp(2)
            | Self::UtilIsSymmetrical
            | Self::GuavaBuilderOp(8)
            | Self::Log4jLevelOp(7)
            | Self::JavaTimeOp(8) => (3, -2),
            // 2 slots -> 1 slot
            Self::GsonBuilderConfig1
            | Self::GsonToJson
            | Self::GsonToJsonTree
            | Self::CfComplete
            | Self::CfCompleteExceptionally
            | Self::CfGetNow
            | Self::CfThenApply
            | Self::CfThenCompose
            | Self::CfThenAccept
            | Self::CfThenRun
            | Self::CfExceptionally
            | Self::CfHandle
            | Self::CfWhenComplete
            | Self::CollectorsGroupingBy2
            | Self::CollectorsMapping
            | Self::LongStreamMap
            | Self::LongStreamFilter
            | Self::LongStreamMapToObj
            | Self::LongStreamMatch(_)
            | Self::DoubleStreamMap
            | Self::DoubleStreamFilter
            | Self::DoubleStreamMapToObj
            | Self::DoubleStreamMatch(_)
            | Self::ImmutableBiMapOf2
            | Self::KotlinKClassIsInstance
            | Self::UtilGetOrElse
            | Self::UtilMapValues
            | Self::UtilPrefix
            | Self::Log4jNewMessage1
            | Self::DecimalFormatFormatObj
            | Self::DateBeforeAfter(_)
            | Self::DateCompareTo
            | Self::ListListIterator1
            | Self::JsonParserInstance
            | Self::UnpooledBuffer2
            | Self::StringBuilderSubOp(1)
            | Self::StringBuilderSubOp(4)
            | Self::StringBuilderSubOp(8)
            | Self::StringBuilderSubOp(9)
            | Self::StringBuilderSubOp(11)
            | Self::StringBuilderSubOp(12)
            | Self::LoggerIsEnabledArg(_)
            | Self::PrimOptOp(5)
            | Self::ServiceLoaderLoad2
            | Self::ValidateCheck(15)
            | Self::CalendarOp(2)
            | Self::CalendarOp(3)
            | Self::InMemStreamOp(2)
            | Self::InMemStreamOp(4)
            | Self::InMemStreamOp(21)
            | Self::InMemStreamOp(27)
            | Self::InMemStreamOp(28)
            | Self::StringBuilderSubOp(13)
            | Self::StreamSupportStream
            | Self::SpliteratorsFromIter
            | Self::UtilFetchChoiceType
            | Self::MapCodecRecursive
            | Self::ArrayUtilsOp(0)
            | Self::ArrayUtilsOp(2)
            | Self::ArrayUtilsOp(3)
            | Self::ArrayUtilsOp(5)
            | Self::ArrayUtilsOp(7)
            | Self::ArrayUtilsOp(8)
            | Self::PathOp(0)
            | Self::PathOp(1)
            | Self::PathOp(2)
            | Self::PathOp(8)
            | Self::PathOp(9)
            | Self::PathOp(10)
            | Self::PathOp(13)
            | Self::PathOp(15)
            | Self::SystemGetProperty2
            | Self::ClassGetResourceAsStream
            | Self::ClassLoaderGetResourceAsStream
            | Self::BreakIteratorOp(12)
            | Self::BreakIteratorOp(15)
            | Self::BreakIteratorOp(16)
            | Self::BreakIteratorOp(17)
            | Self::JoptStringsOp(0)
            | Self::JoptStringsOp(2)
            | Self::UtilWave4Op(1)
            | Self::UtilWave4Op(2)
            | Self::UtilWave4Op(3)
            | Self::UtilWave4Op(4)
            | Self::UtilWave4Op(5)
            | Self::CollectionExtraOp(0)
            | Self::CollectionExtraOp(1)
            | Self::OptionalOr
            | Self::StreamWave4Op(1)
            | Self::DateTimeFormatterOp(1)
            | Self::DateTimeFormatterOp(2)
            | Self::ClassAnnotationOp(_)
            | Self::UriOp(15)
            | Self::UriOp(16)
            | Self::UriOp(17)
            | Self::AsmTypeOp(14)
            | Self::ResourceBundleOp(1)
            | Self::ResourceBundleOp(3)
            | Self::ResourceBundleOp(4)
            | Self::ResourceBundleOp(6)
            | Self::MapEntryWave5Op(4)
            | Self::FuncCombinatorOp(1)
            | Self::FuncCombinatorOp(2)
            | Self::FuncCombinatorOp(5)
            | Self::FuncCombinatorOp(6)
            | Self::FuncCombinatorOp(7)
            | Self::FuncCombinatorOp(8)
            | Self::FuncCombinatorOp(10)
            | Self::FuncCombinatorOp(11)
            | Self::CollectionWave5Op(0)
            | Self::CollectionWave5Op(2)
            | Self::GuavaBuilderOp(6)
            | Self::GuavaBuilderOp(7)
            | Self::GuavaBuilderOp(9)
            | Self::Log4jLevelOp(2)
            | Self::Log4jLevelOp(5)
            | Self::Log4jLevelOp(6)
            | Self::MessageFormatOp(0)
            | Self::MessageFormatOp(1)
            | Self::JavaTimeOp(4)
            | Self::JavaTimeOp(7)
            | Self::CollectorsCollectingAndThen
            | Self::UrlCodecOp(_)
            | Self::Wave6StreamIterOp(3)
            | Self::TriStateOp(2)
            | Self::TriStateOp(3)
            | Self::TypeTokenOp(3)
            | Self::StreamMapMulti => (2, -1),
            // 1 slot -> 1 slot
            _ => (1, 0),
        }
    }

    pub(super) fn elem_effect(self) -> (usize, i32) {
        match self {
            Self::LoggerLogN(n) => (usize::from(n), -i32::from(n)),
            Self::LongStreamEmpty
            | Self::DoubleStreamEmpty
            | Self::HashBiMapCreate0
            | Self::ImmutableBiMapOf0
            | Self::ThreadCurrentThread
            | Self::NumberFormatGetInstance
            | Self::UnpooledBuffer0
            | Self::RoundingModeOp(2)
            | Self::PrimOptOp(9)
            | Self::CalendarOp(0)
            | Self::CalendarOp(10)
            | Self::SpliteratorsEmpty
            | Self::RuntimeGetRuntime
            | Self::BreakIteratorOp(0)
            | Self::BreakIteratorOp(2)
            | Self::BreakIteratorOp(4)
            | Self::BreakIteratorOp(6)
            | Self::StreamWave4Op(0)
            | Self::MapEntryWave5Op(0)
            | Self::MapEntryWave5Op(1)
            | Self::Slf4jLevelOp(0)
            | Self::GuavaBuilderOp(0)
            | Self::GuavaBuilderOp(2)
            | Self::GuavaBuilderOp(4)
            | Self::Log4jLevelOp(0)
            | Self::JavaTimeOp(0)
            | Self::MonthChronoOp(3)
            | Self::MonthChronoOp(8) => (0, 1),
            Self::UtilLogAndPause1
            | Self::LockLock
            | Self::LockUnlock
            | Self::ThrowablePrintStackTrace
            | Self::ValidateCheck(2)
            | Self::ValidateCheck(9)
            | Self::ValidateCheck(12)
            | Self::ValidateCheck(13)
            | Self::InMemStreamOp(0)
            | Self::InMemStreamOp(17)
            | Self::InMemStreamOp(18)
            | Self::ArrayUtilsOp(11)
            | Self::ThreadLocalOp(3)
            | Self::CollectionExtraOp(2)
            | Self::KotlinThrowUninitProp
            | Self::Wave6StreamIterOp(0)
            | Self::ObservableOp(1)
            | Self::Crc32Op(4) => (1, -1),
            Self::LongStreamForEach
            | Self::DoubleStreamForEach
            | Self::UtilLogAndPause2
            | Self::DecimalFormatSetInt
            | Self::PrimOptOp(8)
            | Self::CalendarOp(6)
            | Self::CalendarOp(9)
            | Self::InMemStreamOp(10)
            | Self::InMemStreamOp(11)
            | Self::InMemStreamOp(13)
            | Self::InMemStreamOp(15)
            | Self::InMemStreamOp(19)
            | Self::InMemStreamOp(20)
            | Self::ListReplaceAll
            | Self::BreakIteratorOp(8)
            | Self::UtilWave4Op(0)
            | Self::ThreadLocalOp(2)
            | Self::CollectionExtraOp(3)
            | Self::CollectionExtraOp(4)
            | Self::CollectionExtraOp(5)
            | Self::StreamWave4Op(2)
            | Self::AtomicDoubleOp(1)
            | Self::ThrowableSetStackTrace
            | Self::CollectionWave5Op(1)
            | Self::DistExecutorRunWhenOn
            | Self::Wave6StreamIterOp(1)
            | Self::ObservableOp(0)
            | Self::ObservableOp(3)
            | Self::PropertiesLoad
            | Self::KotlinAddSuppressed(1)
            | Self::ServiceLoaderForEach
            | Self::PointOp(5)
            | Self::Crc32Op(0)
            | Self::Crc32Op(1)
            | Self::StampedLockOp(4) => (2, -2),
            Self::ValidateCheck(3)
            | Self::ValidateCheck(4)
            | Self::ValidateCheck(10)
            | Self::ValidateCheck(11)
            | Self::CalendarOp(4)
            | Self::StringBuilderSubOp(14)
            | Self::KotlinAddSuppressed(0)
            | Self::PointOp(2)
            | Self::PointOp(3)
            | Self::PointOp(4)
            | Self::GsonToJsonAppendable => (3, -3),
            Self::CalendarOp(5)
            | Self::InMemStreamOp(12)
            | Self::InMemStreamOp(14)
            | Self::InMemStreamOp(16)
            | Self::ObfReflSetPrivateValue
            | Self::Crc32Op(2) => (4, -4),
            Self::CollectorsToMap4
            | Self::ColorRgbToHsb
            | Self::StreamReduce3
            | Self::StringBuilderSubOp(0)
            | Self::StringBuilderSubOp(2)
            | Self::StringBuilderSubOp(5)
            | Self::InMemStreamOp(3)
            | Self::InMemStreamOp(5)
            | Self::StreamWave5Op(2)
            | Self::CollectorOf4 => (4, -3),
            Self::CollectorOf5 => (5, -4),
            Self::GsonBuilderConfigInt2
            | Self::GsonBuilderRegisterAdapter
            | Self::GsonFromJson
            | Self::GsonToJsonTyped
            | Self::GsonHelperFromJson
            | Self::CfThenCombine
            | Self::BiMapForcePut
            | Self::UtilCopyAndPut
            | Self::Wave6StreamIterOp(4)
            | Self::MapCompute
            | Self::Log4jNewMessageVarargs
            | Self::ColorHsbToRgb
            | Self::ColorGetHsbColor
            | Self::ListAddAllAt
            | Self::StringBuilderSubOp(3)
            | Self::StringBuilderSubOp(6)
            | Self::StringBuilderSubOp(10)
            | Self::ValidateCheck(1)
            | Self::ValidateCheck(6)
            | Self::ValidateCheck(8)
            | Self::InMemStreamOp(29)
            | Self::ArrayUtilsOp(10)
            | Self::PathOp(14)
            | Self::ObfReflGetPrivateValue
            | Self::ResourceBundleOp(2)
            | Self::AtomicDoubleOp(5)
            | Self::UtilIsSymmetrical
            | Self::GuavaBuilderOp(8)
            | Self::Log4jLevelOp(7)
            | Self::JavaTimeOp(8) => (3, -2),
            Self::GsonBuilderConfig1
            | Self::GsonBuilderConfigDouble
            | Self::GsonToJson
            | Self::GsonToJsonTree
            | Self::CfComplete
            | Self::CfCompleteExceptionally
            | Self::CfGetNow
            | Self::CfThenApply
            | Self::CfThenCompose
            | Self::CfThenAccept
            | Self::CfThenRun
            | Self::CfExceptionally
            | Self::CfHandle
            | Self::CfWhenComplete
            | Self::CollectorsGroupingBy2
            | Self::CollectorsMapping
            | Self::LongStreamRange(_)
            | Self::LongStreamMap
            | Self::LongStreamFilter
            | Self::LongStreamMapToObj
            | Self::LongStreamMatch(_)
            | Self::LongStreamLimit
            | Self::LongStreamSkip
            | Self::DoubleStreamMap
            | Self::DoubleStreamFilter
            | Self::DoubleStreamMapToObj
            | Self::DoubleStreamMatch(_)
            | Self::DoubleStreamLimit
            | Self::DoubleStreamSkip
            | Self::ImmutableBiMapOf2
            | Self::KotlinKClassIsInstance
            | Self::UtilGetOrElse
            | Self::UtilMapValues
            | Self::UtilPrefix
            | Self::Log4jNewMessage1
            | Self::DecimalFormatFormatDouble
            | Self::DecimalFormatFormatLong
            | Self::DecimalFormatFormatObj
            | Self::DateBeforeAfter(_)
            | Self::DateCompareTo
            | Self::ListListIterator1
            | Self::JsonParserInstance
            | Self::UnpooledBuffer2
            | Self::StringBuilderSubOp(1)
            | Self::StringBuilderSubOp(4)
            | Self::StringBuilderSubOp(8)
            | Self::StringBuilderSubOp(9)
            | Self::StringBuilderSubOp(11)
            | Self::StringBuilderSubOp(12)
            | Self::LoggerIsEnabledArg(_)
            | Self::PrimOptOp(5)
            | Self::PrimOptOp(6)
            | Self::PrimOptOp(7)
            | Self::ServiceLoaderLoad2
            | Self::ValidateCheck(15)
            | Self::CalendarOp(2)
            | Self::CalendarOp(3)
            | Self::InMemStreamOp(2)
            | Self::InMemStreamOp(4)
            | Self::InMemStreamOp(21)
            | Self::InMemStreamOp(23)
            | Self::InMemStreamOp(24)
            | Self::InMemStreamOp(27)
            | Self::InMemStreamOp(28)
            | Self::StringBuilderSubOp(13)
            | Self::StreamSupportStream
            | Self::SpliteratorsFromIter
            | Self::UtilFetchChoiceType
            | Self::MapCodecRecursive
            | Self::ArrayUtilsOp(0)
            | Self::ArrayUtilsOp(1)
            | Self::ArrayUtilsOp(2)
            | Self::ArrayUtilsOp(3)
            | Self::ArrayUtilsOp(4)
            | Self::ArrayUtilsOp(5)
            | Self::ArrayUtilsOp(6)
            | Self::ArrayUtilsOp(7)
            | Self::ArrayUtilsOp(8)
            | Self::ArrayUtilsOp(9)
            | Self::PathOp(0)
            | Self::PathOp(1)
            | Self::PathOp(2)
            | Self::PathOp(8)
            | Self::PathOp(9)
            | Self::PathOp(10)
            | Self::PathOp(13)
            | Self::PathOp(15)
            | Self::SystemGetProperty2
            | Self::ClassGetResourceAsStream
            | Self::ClassLoaderGetResourceAsStream
            | Self::BreakIteratorOp(12)
            | Self::BreakIteratorOp(15)
            | Self::BreakIteratorOp(16)
            | Self::BreakIteratorOp(17)
            | Self::JoptStringsOp(0)
            | Self::JoptStringsOp(2)
            | Self::UtilWave4Op(1)
            | Self::UtilWave4Op(2)
            | Self::UtilWave4Op(3)
            | Self::UtilWave4Op(4)
            | Self::UtilWave4Op(5)
            | Self::CollectionExtraOp(0)
            | Self::CollectionExtraOp(1)
            | Self::OptionalOr
            | Self::StreamWave4Op(1)
            | Self::DateTimeFormatterOp(1)
            | Self::DateTimeFormatterOp(2)
            | Self::ClassAnnotationOp(_)
            | Self::UriOp(15)
            | Self::UriOp(16)
            | Self::UriOp(17)
            | Self::AsmTypeOp(14)
            | Self::ResourceBundleOp(1)
            | Self::ResourceBundleOp(3)
            | Self::ResourceBundleOp(4)
            | Self::ResourceBundleOp(6)
            | Self::AtomicDoubleOp(2)
            | Self::AtomicDoubleOp(3)
            | Self::AtomicDoubleOp(4)
            | Self::MapEntryWave5Op(4)
            | Self::FuncCombinatorOp(1)
            | Self::FuncCombinatorOp(2)
            | Self::FuncCombinatorOp(5)
            | Self::FuncCombinatorOp(6)
            | Self::FuncCombinatorOp(7)
            | Self::FuncCombinatorOp(8)
            | Self::FuncCombinatorOp(10)
            | Self::FuncCombinatorOp(11)
            | Self::CollectionWave5Op(0)
            | Self::CollectionWave5Op(2)
            | Self::GuavaBuilderOp(6)
            | Self::GuavaBuilderOp(7)
            | Self::GuavaBuilderOp(9)
            | Self::Log4jLevelOp(2)
            | Self::Log4jLevelOp(5)
            | Self::Log4jLevelOp(6)
            | Self::MessageFormatOp(0)
            | Self::MessageFormatOp(1)
            | Self::JavaTimeOp(4)
            | Self::JavaTimeOp(7)
            | Self::CollectorsCollectingAndThen
            | Self::UrlCodecOp(_)
            | Self::Wave6StreamIterOp(3)
            | Self::TriStateOp(2)
            | Self::TriStateOp(3)
            | Self::TypeTokenOp(3)
            | Self::StreamMapMulti
            | Self::TemporalAmountOp(1)
            | Self::StampedLockOp(1)
            | Self::StampedLockOp(9)
            | Self::StampedLockOp(10)
            | Self::StampedLockOp(11) => (2, -1),
            _ => (1, 0),
        }
    }
}
