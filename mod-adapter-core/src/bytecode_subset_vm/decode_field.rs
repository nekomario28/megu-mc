// SPDX-License-Identifier: LGPL-3.0-or-later
//! Field-access decoding (`getfield`/`putfield`/`getstatic`/`putstatic`) against the mod-owned
//! field store, with the type-assignability checks the verifier requires.

use super::*;

/// Resolve one `getfield`/`putfield`/`getstatic`/`putstatic` operand.
///
/// The only field a verified method may touch is one declared by the
/// class being verified, with a scalar descriptor. That is the whole
/// security gate: `net/minecraft/*`, `java/*`, loader API classes, and
/// other mods' classes can never be named, because their owner is not
/// this class.
pub(super) fn decode_field(ctx: &DecodeCtx<'_>, at: usize, opcode: u8, index: u16) -> DResult<Decoded> {
    let (class, name, descriptor) = ctx.cp.field_ref(index)?;
    // Read-only backed host value fields (e.g. `Level.isClientSide:Z` and
    // `Vec3.x/y/z:D`) lower onto their exact host/arena accessors while keeping
    // writes (`putfield`/`putstatic`) to foreign classes strictly forbidden.
    if opcode == 0xB4 {
        if matches!(
            class,
            "net/minecraft/world/level/Level"
                | "net/minecraft/server/level/ServerLevel"
                | "net/minecraft/world/level/LevelAccessor"
        ) && name == "isClientSide"
            && descriptor == "Z"
        {
            return Ok(Decoded {
                insn: Insn::InvokeMod(ModHostCall::LevelIsClientSide),
                width: 3,
            });
        }
        if matches!(
            class,
            "net/minecraft/world/level/Level"
                | "net/minecraft/server/level/ServerLevel"
                | "net/minecraft/world/level/LevelAccessor"
        ) && name == "random"
            && descriptor == "Lnet/minecraft/util/RandomSource;"
        {
            return Ok(Decoded {
                insn: Insn::InvokeMod(ModHostCall::LevelGetRandom),
                width: 3,
            });
        }
        if class == "net/minecraft/world/phys/Vec3" && descriptor == "D" {
            let axis = match name {
                "x" => Some(0),
                "y" => Some(1),
                "z" => Some(2),
                _ => None,
            };
            if let Some(axis) = axis {
                return Ok(Decoded {
                    insn: Insn::ReadVec3Coord(axis),
                    width: 3,
                });
            }
        }
        if class == "net/minecraft/world/phys/AABB" && descriptor == "D" {
            let axis = match name {
                "minX" => Some(0),
                "minY" => Some(1),
                "minZ" => Some(2),
                "maxX" => Some(3),
                "maxY" => Some(4),
                "maxZ" => Some(5),
                _ => None,
            };
            if let Some(axis) = axis {
                return Ok(Decoded {
                    insn: Insn::ReadAabbCoord(axis),
                    width: 3,
                });
            }
        }
    }
    // Read-only pure immutable JDK / Kotlin / DFU / Log4j static constant fields.
    // Writes (`putstatic` 0xB3) to any foreign class remain strictly forbidden.
    if opcode == 0xB2 {
        let pure_const = match (class, name, descriptor) {
            ("java/lang/Boolean", "TRUE", "Ljava/lang/Boolean;") => Some(PureConstKind::BooleanTrue),
            ("java/lang/Boolean", "FALSE", "Ljava/lang/Boolean;") => Some(PureConstKind::BooleanFalse),
            ("java/util/Locale", "ROOT", "Ljava/util/Locale;") => Some(PureConstKind::LocaleRoot),
            ("kotlin/Unit", "INSTANCE", "Lkotlin/Unit;") => Some(PureConstKind::KotlinUnit),
            ("java/util/Collections", "EMPTY_LIST", "Ljava/util/List;") => {
                Some(PureConstKind::EmptyList)
            }
            ("java/util/Collections", "EMPTY_SET", "Ljava/util/Set;") => {
                Some(PureConstKind::EmptySet)
            }
            ("java/util/Collections", "EMPTY_MAP", "Ljava/util/Map;") => {
                Some(PureConstKind::EmptyMap)
            }
            (
                "com/mojang/serialization/Codec",
                "BOOL",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("BOOL")),
            (
                "com/mojang/serialization/Codec",
                "BYTE",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("BYTE")),
            (
                "com/mojang/serialization/Codec",
                "SHORT",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("SHORT")),
            (
                "com/mojang/serialization/Codec",
                "INT",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("INT")),
            (
                "com/mojang/serialization/Codec",
                "LONG",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("LONG")),
            (
                "com/mojang/serialization/Codec",
                "FLOAT",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("FLOAT")),
            (
                "com/mojang/serialization/Codec",
                "DOUBLE",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("DOUBLE")),
            (
                "com/mojang/serialization/Codec",
                "STRING",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("STRING")),
            (
                "com/mojang/serialization/Codec",
                "BYTE_BUFFER",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("BYTE_BUFFER")),
            (
                "com/mojang/serialization/Codec",
                "INT_STREAM",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("INT_STREAM")),
            (
                "com/mojang/serialization/Codec",
                "LONG_STREAM",
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
                    | "Lcom/mojang/serialization/Codec;",
            ) => Some(PureConstKind::CodecPrimitive("LONG_STREAM")),
            ("org/apache/logging/log4j/Level", "OFF", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("OFF"))
            }
            ("org/slf4j/event/Level", "ERROR", "Lorg/slf4j/event/Level;") => {
                Some(PureConstKind::Slf4jLevel("ERROR"))
            }
            ("org/slf4j/event/Level", "WARN", "Lorg/slf4j/event/Level;") => {
                Some(PureConstKind::Slf4jLevel("WARN"))
            }
            ("org/slf4j/event/Level", "INFO", "Lorg/slf4j/event/Level;") => {
                Some(PureConstKind::Slf4jLevel("INFO"))
            }
            ("org/slf4j/event/Level", "DEBUG", "Lorg/slf4j/event/Level;") => {
                Some(PureConstKind::Slf4jLevel("DEBUG"))
            }
            ("org/slf4j/event/Level", "TRACE", "Lorg/slf4j/event/Level;") => {
                Some(PureConstKind::Slf4jLevel("TRACE"))
            }
            ("java/util/logging/Level", "SEVERE", "Ljava/util/logging/Level;") => {
                Some(PureConstKind::JulLevel("SEVERE"))
            }
            ("java/util/logging/Level", "WARNING", "Ljava/util/logging/Level;") => {
                Some(PureConstKind::JulLevel("WARNING"))
            }
            ("java/util/logging/Level", "INFO", "Ljava/util/logging/Level;") => {
                Some(PureConstKind::JulLevel("INFO"))
            }
            ("java/util/logging/Level", "CONFIG", "Ljava/util/logging/Level;") => {
                Some(PureConstKind::JulLevel("CONFIG"))
            }
            ("java/util/logging/Level", "FINE", "Ljava/util/logging/Level;") => {
                Some(PureConstKind::JulLevel("FINE"))
            }
            ("java/util/logging/Level", "FINER", "Ljava/util/logging/Level;") => {
                Some(PureConstKind::JulLevel("FINER"))
            }
            ("java/util/logging/Level", "FINEST", "Ljava/util/logging/Level;") => {
                Some(PureConstKind::JulLevel("FINEST"))
            }
            ("java/util/logging/Level", "ALL", "Ljava/util/logging/Level;") => {
                Some(PureConstKind::JulLevel("ALL"))
            }
            ("java/util/logging/Level", "OFF", "Ljava/util/logging/Level;") => {
                Some(PureConstKind::JulLevel("OFF"))
            }
            ("net/minecraft/Util", "NIL_UUID", "Ljava/util/UUID;") => {
                Some(PureConstKind::UtilNilUuid)
            }
            ("net/minecraft/Util", "timeSource", "Ljava/util/function/LongSupplier;")
            | ("net/minecraft/Util", "timeSource", "Lnet/minecraft/util/TimeSource$NanoTimeSource;") => {
                Some(PureConstKind::UtilTimeSource)
            }
            ("java/math/MathContext", "UNLIMITED", "Ljava/math/MathContext;") => {
                Some(PureConstKind::MathContextConst(0, "HALF_UP"))
            }
            ("java/math/MathContext", "DECIMAL32", "Ljava/math/MathContext;") => {
                Some(PureConstKind::MathContextConst(7, "HALF_EVEN"))
            }
            ("java/math/MathContext", "DECIMAL64", "Ljava/math/MathContext;") => {
                Some(PureConstKind::MathContextConst(16, "HALF_EVEN"))
            }
            ("java/math/MathContext", "DECIMAL128", "Ljava/math/MathContext;") => {
                Some(PureConstKind::MathContextConst(34, "HALF_EVEN"))
            }
            ("java/time/Duration", "ZERO", "Ljava/time/Duration;") => {
                Some(PureConstKind::DurationZero)
            }
            ("java/util/concurrent/TimeUnit", "NANOSECONDS", "Ljava/util/concurrent/TimeUnit;") => {
                Some(PureConstKind::TimeUnitConst("NANOSECONDS"))
            }
            ("java/util/concurrent/TimeUnit", "MICROSECONDS", "Ljava/util/concurrent/TimeUnit;") => {
                Some(PureConstKind::TimeUnitConst("MICROSECONDS"))
            }
            ("java/util/concurrent/TimeUnit", "MILLISECONDS", "Ljava/util/concurrent/TimeUnit;") => {
                Some(PureConstKind::TimeUnitConst("MILLISECONDS"))
            }
            ("java/util/concurrent/TimeUnit", "SECONDS", "Ljava/util/concurrent/TimeUnit;") => {
                Some(PureConstKind::TimeUnitConst("SECONDS"))
            }
            ("java/util/concurrent/TimeUnit", "MINUTES", "Ljava/util/concurrent/TimeUnit;") => {
                Some(PureConstKind::TimeUnitConst("MINUTES"))
            }
            ("java/util/concurrent/TimeUnit", "HOURS", "Ljava/util/concurrent/TimeUnit;") => {
                Some(PureConstKind::TimeUnitConst("HOURS"))
            }
            ("java/util/concurrent/TimeUnit", "DAYS", "Ljava/util/concurrent/TimeUnit;") => {
                Some(PureConstKind::TimeUnitConst("DAYS"))
            }
            ("org/apache/logging/log4j/Level", "FATAL", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("FATAL"))
            }
            ("org/apache/logging/log4j/Level", "ERROR", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("ERROR"))
            }
            ("org/apache/logging/log4j/Level", "WARN", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("WARN"))
            }
            ("org/apache/logging/log4j/Level", "INFO", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("INFO"))
            }
            ("org/apache/logging/log4j/Level", "DEBUG", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("DEBUG"))
            }
            ("org/apache/logging/log4j/Level", "TRACE", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("TRACE"))
            }
            ("org/apache/logging/log4j/Level", "ALL", "Lorg/apache/logging/log4j/Level;") => {
                Some(PureConstKind::Log4jLevel("ALL"))
            }
            ("java/util/Locale", "ENGLISH", "Ljava/util/Locale;") => {
                Some(PureConstKind::LocaleTag("en"))
            }
            ("java/util/Locale", "US", "Ljava/util/Locale;") => {
                Some(PureConstKind::LocaleTag("en_US"))
            }
            ("java/util/Locale", "UK", "Ljava/util/Locale;") => {
                Some(PureConstKind::LocaleTag("en_GB"))
            }
            ("java/util/Locale", "CANADA", "Ljava/util/Locale;") => {
                Some(PureConstKind::LocaleTag("en_CA"))
            }
            ("java/util/Locale", "GERMAN", "Ljava/util/Locale;") => {
                Some(PureConstKind::LocaleTag("de"))
            }
            ("java/util/Locale", "FRENCH", "Ljava/util/Locale;") => {
                Some(PureConstKind::LocaleTag("fr"))
            }
            ("java/util/Locale", "JAPANESE", "Ljava/util/Locale;") => {
                Some(PureConstKind::LocaleTag("ja"))
            }
            ("java/util/Locale", "CHINESE", "Ljava/util/Locale;") => {
                Some(PureConstKind::LocaleTag("zh"))
            }
            ("java/nio/charset/StandardCharsets", "UTF_8", "Ljava/nio/charset/Charset;") => {
                Some(PureConstKind::Charset("UTF-8"))
            }
            ("java/nio/charset/StandardCharsets", "US_ASCII", "Ljava/nio/charset/Charset;") => {
                Some(PureConstKind::Charset("US-ASCII"))
            }
            ("java/nio/charset/StandardCharsets", "ISO_8859_1", "Ljava/nio/charset/Charset;") => {
                Some(PureConstKind::Charset("ISO-8859-1"))
            }
            ("java/nio/charset/StandardCharsets", "UTF_16", "Ljava/nio/charset/Charset;") => {
                Some(PureConstKind::Charset("UTF-16"))
            }
            ("java/nio/charset/StandardCharsets", "UTF_16BE", "Ljava/nio/charset/Charset;") => {
                Some(PureConstKind::Charset("UTF-16BE"))
            }
            ("java/nio/charset/StandardCharsets", "UTF_16LE", "Ljava/nio/charset/Charset;") => {
                Some(PureConstKind::Charset("UTF-16LE"))
            }
            ("java/nio/ByteOrder", "BIG_ENDIAN", "Ljava/nio/ByteOrder;") => {
                Some(PureConstKind::ByteOrder("BIG_ENDIAN"))
            }
            ("java/nio/ByteOrder", "LITTLE_ENDIAN", "Ljava/nio/ByteOrder;") => {
                Some(PureConstKind::ByteOrder("LITTLE_ENDIAN"))
            }
            ("java/lang/System", "out", "Ljava/io/PrintStream;") => {
                Some(PureConstKind::SystemPrintStream("stdout"))
            }
            ("java/lang/System", "err", "Ljava/io/PrintStream;") => {
                Some(PureConstKind::SystemPrintStream("stderr"))
            }
            ("java/math/BigInteger", "ZERO", "Ljava/math/BigInteger;") => {
                Some(PureConstKind::BigNumConst("java/math/BigInteger", "0"))
            }
            ("java/math/BigInteger", "ONE", "Ljava/math/BigInteger;") => {
                Some(PureConstKind::BigNumConst("java/math/BigInteger", "1"))
            }
            ("java/math/BigInteger", "TWO", "Ljava/math/BigInteger;") => {
                Some(PureConstKind::BigNumConst("java/math/BigInteger", "2"))
            }
            ("java/math/BigInteger", "TEN", "Ljava/math/BigInteger;") => {
                Some(PureConstKind::BigNumConst("java/math/BigInteger", "10"))
            }
            ("java/math/BigDecimal", "ZERO", "Ljava/math/BigDecimal;") => {
                Some(PureConstKind::BigNumConst("java/math/BigDecimal", "0"))
            }
            ("java/math/BigDecimal", "ONE", "Ljava/math/BigDecimal;") => {
                Some(PureConstKind::BigNumConst("java/math/BigDecimal", "1"))
            }
            ("java/math/BigDecimal", "TEN", "Ljava/math/BigDecimal;") => {
                Some(PureConstKind::BigNumConst("java/math/BigDecimal", "10"))
            }
            (
                "java/lang/StackWalker$Option",
                "RETAIN_CLASS_REFERENCE",
                "Ljava/lang/StackWalker$Option;",
            ) => Some(PureConstKind::StackWalkerOption("RETAIN_CLASS_REFERENCE")),
            (
                "java/lang/StackWalker$Option",
                "SHOW_REFLECT_FRAMES",
                "Ljava/lang/StackWalker$Option;",
            ) => Some(PureConstKind::StackWalkerOption("SHOW_REFLECT_FRAMES")),
            (
                "java/lang/StackWalker$Option",
                "SHOW_HIDDEN_FRAMES",
                "Ljava/lang/StackWalker$Option;",
            ) => Some(PureConstKind::StackWalkerOption("SHOW_HIDDEN_FRAMES")),
            ("java/awt/Color", "WHITE" | "white", "Ljava/awt/Color;") => {
                Some(PureConstKind::AwtColor(0xFFFF_FFFFu32 as i32))
            }
            ("java/awt/Color", "BLACK" | "black", "Ljava/awt/Color;") => {
                Some(PureConstKind::AwtColor(0xFF00_0000u32 as i32))
            }
            ("java/awt/Color", "RED" | "red", "Ljava/awt/Color;") => {
                Some(PureConstKind::AwtColor(0xFFFF_0000u32 as i32))
            }
            ("java/awt/Color", "GREEN" | "green", "Ljava/awt/Color;") => {
                Some(PureConstKind::AwtColor(0xFF00_FF00u32 as i32))
            }
            ("java/awt/Color", "BLUE" | "blue", "Ljava/awt/Color;") => {
                Some(PureConstKind::AwtColor(0xFF00_00FFu32 as i32))
            }
            ("java/awt/Color", "YELLOW" | "yellow", "Ljava/awt/Color;") => {
                Some(PureConstKind::AwtColor(0xFFFF_FF00u32 as i32))
            }
            ("java/awt/Color", "CYAN" | "cyan", "Ljava/awt/Color;") => {
                Some(PureConstKind::AwtColor(0xFF00_FFFFu32 as i32))
            }
            ("java/awt/Color", "MAGENTA" | "magenta", "Ljava/awt/Color;") => {
                Some(PureConstKind::AwtColor(0xFFFF_00FFu32 as i32))
            }
            ("java/awt/Color", "ORANGE" | "orange", "Ljava/awt/Color;") => {
                Some(PureConstKind::AwtColor(0xFFFF_C800u32 as i32))
            }
            ("java/awt/Color", "PINK" | "pink", "Ljava/awt/Color;") => {
                Some(PureConstKind::AwtColor(0xFFFF_AFAFu32 as i32))
            }
            ("java/awt/Color", "GRAY" | "gray", "Ljava/awt/Color;") => {
                Some(PureConstKind::AwtColor(0xFF80_8080u32 as i32))
            }
            ("java/awt/Color", "LIGHT_GRAY" | "lightGray", "Ljava/awt/Color;") => {
                Some(PureConstKind::AwtColor(0xFFC0_C0C0u32 as i32))
            }
            ("java/awt/Color", "DARK_GRAY" | "darkGray", "Ljava/awt/Color;") => {
                Some(PureConstKind::AwtColor(0xFF40_4040u32 as i32))
            }
            (
                "java/math/RoundingMode",
                "UP" | "DOWN" | "CEILING" | "FLOOR" | "HALF_UP" | "HALF_DOWN" | "HALF_EVEN"
                | "UNNECESSARY",
                "Ljava/math/RoundingMode;",
            ) => Some(PureConstKind::RoundingMode(match name {
                "UP" => "UP",
                "DOWN" => "DOWN",
                "CEILING" => "CEILING",
                "FLOOR" => "FLOOR",
                "HALF_UP" => "HALF_UP",
                "HALF_DOWN" => "HALF_DOWN",
                "HALF_EVEN" => "HALF_EVEN",
                _ => "UNNECESSARY",
            })),
            (
                "java/nio/charset/CodingErrorAction",
                "IGNORE" | "REPLACE" | "REPORT",
                "Ljava/nio/charset/CodingErrorAction;",
            ) => Some(PureConstKind::CodingErrorAction(match name {
                "IGNORE" => "IGNORE",
                "REPLACE" => "REPLACE",
                _ => "REPORT",
            })),
            (
                "java/util/stream/Collector$Characteristics",
                "CONCURRENT" | "UNORDERED" | "IDENTITY_FINISH",
                "Ljava/util/stream/Collector$Characteristics;",
            ) => Some(PureConstKind::CollectorCharacteristic(match name {
                "CONCURRENT" => "CONCURRENT",
                "UNORDERED" => "UNORDERED",
                _ => "IDENTITY_FINISH",
            })),
            (
                "org/objectweb/asm/Type",
                "VOID_TYPE" | "BOOLEAN_TYPE" | "CHAR_TYPE" | "BYTE_TYPE" | "SHORT_TYPE"
                | "INT_TYPE" | "FLOAT_TYPE" | "LONG_TYPE" | "DOUBLE_TYPE",
                "Lorg/objectweb/asm/Type;",
            ) => Some(PureConstKind::AsmTypeConst(match name {
                "VOID_TYPE" => "V",
                "BOOLEAN_TYPE" => "Z",
                "CHAR_TYPE" => "C",
                "BYTE_TYPE" => "B",
                "SHORT_TYPE" => "S",
                "INT_TYPE" => "I",
                "FLOAT_TYPE" => "F",
                "LONG_TYPE" => "J",
                _ => "D",
            })),
            (
                "java/time/format/DateTimeFormatter",
                "ISO_LOCAL_DATE"
                | "ISO_OFFSET_DATE"
                | "ISO_DATE"
                | "ISO_LOCAL_TIME"
                | "ISO_OFFSET_TIME"
                | "ISO_TIME"
                | "ISO_LOCAL_DATE_TIME"
                | "ISO_OFFSET_DATE_TIME"
                | "ISO_ZONED_DATE_TIME"
                | "ISO_DATE_TIME"
                | "ISO_ORDINAL_DATE"
                | "ISO_WEEK_DATE"
                | "ISO_INSTANT"
                | "BASIC_ISO_DATE"
                | "RFC_1123_DATE_TIME",
                "Ljava/time/format/DateTimeFormatter;",
            ) => Some(PureConstKind::DateTimeFormatterConst(match name {
                "ISO_LOCAL_DATE" => "yyyy-MM-dd",
                "ISO_OFFSET_DATE" => "yyyy-MM-ddXXX",
                "ISO_DATE" => "yyyy-MM-dd",
                "ISO_LOCAL_TIME" => "HH:mm:ss",
                "ISO_OFFSET_TIME" => "HH:mm:ssXXX",
                "ISO_TIME" => "HH:mm:ss",
                "ISO_LOCAL_DATE_TIME" => "yyyy-MM-dd'T'HH:mm:ss",
                "ISO_OFFSET_DATE_TIME" => "yyyy-MM-dd'T'HH:mm:ssXXX",
                "ISO_ZONED_DATE_TIME" => "yyyy-MM-dd'T'HH:mm:ssXXX'['VV']'",
                "ISO_DATE_TIME" => "yyyy-MM-dd'T'HH:mm:ss",
                "ISO_ORDINAL_DATE" => "yyyy-DDD",
                "ISO_WEEK_DATE" => "YYYY-'W'ww-e",
                "ISO_INSTANT" => "yyyy-MM-dd'T'HH:mm:ss'Z'",
                "BASIC_ISO_DATE" => "yyyyMMdd",
                _ => "EEE, dd MMM yyyy HH:mm:ss z",
            })),
            ("java/time/ZoneOffset", "UTC", "Ljava/time/ZoneOffset;") => {
                Some(PureConstKind::ZoneOffsetConst("Z"))
            }
            ("java/time/Instant", "EPOCH", "Ljava/time/Instant;") => {
                Some(PureConstKind::InstantEpoch)
            }
            (
                "net/fabricmc/fabric/api/util/TriState",
                "FALSE" | "TRUE" | "DEFAULT",
                "Lnet/fabricmc/fabric/api/util/TriState;",
            ) => Some(PureConstKind::TriStateConst(match name {
                "FALSE" => "FALSE",
                "TRUE" => "TRUE",
                _ => "DEFAULT",
            })),
            (
                "java/time/Month",
                "JANUARY" | "FEBRUARY" | "MARCH" | "APRIL" | "MAY" | "JUNE" | "JULY" | "AUGUST"
                | "SEPTEMBER" | "OCTOBER" | "NOVEMBER" | "DECEMBER",
                "Ljava/time/Month;",
            ) => Some(PureConstKind::MonthConst(match name {
                "JANUARY" => "JANUARY",
                "FEBRUARY" => "FEBRUARY",
                "MARCH" => "MARCH",
                "APRIL" => "APRIL",
                "MAY" => "MAY",
                "JUNE" => "JUNE",
                "JULY" => "JULY",
                "AUGUST" => "AUGUST",
                "SEPTEMBER" => "SEPTEMBER",
                "OCTOBER" => "OCTOBER",
                "NOVEMBER" => "NOVEMBER",
                _ => "DECEMBER",
            })),
            (
                "java/time/temporal/ChronoUnit",
                "NANOS" | "MICROS" | "MILLIS" | "SECONDS" | "MINUTES" | "HOURS" | "HALF_DAYS"
                | "DAYS" | "WEEKS" | "MONTHS" | "YEARS" | "DECADES" | "CENTURIES" | "MILLENNIA"
                | "ERAS" | "FOREVER",
                "Ljava/time/temporal/ChronoUnit;",
            ) => Some(PureConstKind::ChronoUnitConst(match name {
                "NANOS" => "NANOS",
                "MICROS" => "MICROS",
                "MILLIS" => "MILLIS",
                "SECONDS" => "SECONDS",
                "MINUTES" => "MINUTES",
                "HOURS" => "HOURS",
                "HALF_DAYS" => "HALF_DAYS",
                "DAYS" => "DAYS",
                "WEEKS" => "WEEKS",
                "MONTHS" => "MONTHS",
                "YEARS" => "YEARS",
                "DECADES" => "DECADES",
                "CENTURIES" => "CENTURIES",
                "MILLENNIA" => "MILLENNIA",
                "ERAS" => "ERAS",
                _ => "FOREVER",
            })),
            (
                "net/minecraft/util/datafix/fixes/References",
                _,
                "Lcom/mojang/datafixers/DSL$TypeReference;",
            ) => Some(PureConstKind::DataFixReference),
            _ => None,
        };
        if let Some(kind) = pure_const {
            return Ok(Decoded {
                insn: Insn::PureConst(kind),
                width: 3,
            });
        }
    }
    if ctx.profile == WidenProfile::Wide
        && !is_forbidden_class(class)
        && is_client_or_datagen_trap_class(class)
    {
        if let Some(width) = field_descriptor_slot_width(descriptor) {
            let (pops, push_slots, elem_pops, elem_push) = match opcode {
                0xB2 => (0, width, 0, 1),
                0xB3 => (width, 0, 1, 0),
                0xB4 => (1, width, 1, 1),
                _ => (1 + width, 0, 2, 0),
            };
            return Ok(Decoded {
                insn: Insn::ClientOnlyTrap {
                    owner: class.to_string(),
                    member: format!("{name}:{descriptor}"),
                    pops,
                    push_slots,
                    elem_pops,
                    elem_push,
                },
                width: 3,
            });
        }
    }
    if ctx.profile == WidenProfile::Wide
        && !is_forbidden_class(class)
        && ctx
            .pool
            .is_some_and(|p| p.is_absent_optional_dep_class(class))
    {
        if let Some(width) = field_descriptor_slot_width(descriptor) {
            let (pops, push_slots, elem_pops, elem_push) = match opcode {
                0xB2 => (0, width, 0, 1),
                0xB3 => (width, 0, 1, 0),
                0xB4 => (1, width, 1, 1),
                _ => (1 + width, 0, 2, 0),
            };
            return Ok(Decoded {
                insn: Insn::AbsentOptionalDepTrap {
                    owner: class.to_string(),
                    member: format!("{name}:{descriptor}"),
                    pops,
                    push_slots,
                    elem_pops,
                    elem_push,
                },
                width: 3,
            });
        }
    }
    // Read-only getstatic / getfield on backed shim-surface classes whose
    // field signature is explicitly declared in `shim-surface.json` (or
    // AT-widened via an explicit `accesstransformer.cfg` / `accesswidener`
    // entry matching a backed `at_fields` row; foreign writes remain forbidden).
    if ctx.profile == WidenProfile::Wide
        && matches!(opcode, 0xB2 | 0xB4)
        && !is_forbidden_class(class)
        && (shim_surface().declares_backed_field(class, name, descriptor)
            || (ctx.pool.is_some_and(|p| p.is_at_widened_field(class, name))
                && shim_surface().declares_backed_at_field(class, name, descriptor)))
    {
        if let Some(value_type) = parse_pool_field_type(descriptor) {
            let insn = if opcode == 0xB2 {
                Insn::GetSurfaceStatic {
                    owner: class.to_string(),
                    name: name.to_string(),
                    descriptor: descriptor.to_string(),
                    value_type,
                }
            } else {
                Insn::ReadSurfaceField {
                    owner: class.to_string(),
                    name: name.to_string(),
                    value_type,
                }
            };
            return Ok(Decoded { insn, width: 3 });
        }
    }
    // Hook-local overlay `putfield` (0xB5 ONLY — never `putstatic` and never
    // arbitrary `at_fields`) on backed mutable host/math surface classes OR the
    // explicit rollback-overlay server fields (`ServerGamePacketListenerImpl.aboveGround*TickCount`,
    // `BlockBehaviour$Properties.drops`).
    if ctx.profile == WidenProfile::Wide
        && opcode == 0xB5
        && ((is_backed_mutable_surface_owner(class)
            && shim_surface().declares_backed_field(class, name, descriptor))
            || is_safe_constant_private_field(class, name, true, ctx.pool))
    {
        if let Some(value_type) = parse_pool_field_type(descriptor) {
            return Ok(Decoded {
                insn: Insn::WriteSurfaceField {
                    name: name.to_string(),
                    value_type,
                },
                width: 3,
            });
        }
    }
    if ctx.profile == WidenProfile::Wide
        && matches!(opcode, 0xB4 | 0xB5)
        && class == "java/awt/Point"
        && matches!((name, descriptor), ("x" | "y", "I"))
    {
        let insn = if opcode == 0xB4 {
            Insn::GetPoolField {
                name: name.to_string(),
                value_type: WideType::Int,
            }
        } else {
            Insn::PutPoolField {
                name: name.to_string(),
                value_type: WideType::Int,
            }
        };
        return Ok(Decoded { insn, width: 3 });
    }
    let value_type = if class == ctx.own_class {
        WideType::from_scalar_field_descriptor(descriptor)
    } else {
        None
    };
    if let Some(value_type) = value_type {
        let field = ModFieldRef {
            class: class.to_string(),
            name: name.to_string(),
            descriptor: descriptor.to_string(),
            value_type,
        };
        let insn = match opcode {
            0xB2 => Insn::GetStatic(field),
            0xB3 => Insn::PutStatic(field),
            0xB4 => Insn::GetField(field),
            _ => Insn::PutField(field),
        };
        return Ok(Decoded { insn, width: 3 });
    }
    if let Some(pool) = ctx.pool {
        if !is_forbidden_class(class) && pool.get(class).is_some() {
            if let Some(pool_ty) = parse_pool_field_type(descriptor) {
                let insn = match opcode {
                    0xB2 => Insn::GetPoolStatic {
                        owner: class.to_string(),
                        name: name.to_string(),
                        value_type: pool_ty,
                    },
                    0xB3 => Insn::PutPoolStatic {
                        owner: class.to_string(),
                        name: name.to_string(),
                        value_type: pool_ty,
                    },
                    0xB4 => Insn::GetPoolField {
                        name: name.to_string(),
                        value_type: pool_ty,
                    },
                    _ => Insn::PutPoolField {
                        name: name.to_string(),
                        value_type: pool_ty,
                    },
                };
                return Ok(Decoded { insn, width: 3 });
            }
        }
    }
    Err(verr(VmError::ForbiddenFieldAccess {
        offset: at,
        class: class.to_string(),
        field: name.to_string(),
    }))
}

pub(super) fn parse_pool_field_type(descriptor: &str) -> Option<WideType> {
    if let Some(scalar) = WideType::from_scalar_field_descriptor(descriptor) {
        return Some(scalar);
    }
    if let Some(inner) = descriptor.strip_prefix('L').and_then(|s| s.strip_suffix(';')) {
        if !inner.is_empty()
            && (!is_forbidden_class(inner) || is_safe_granular_forbidden_owner(inner))
        {
            return Some(WideType::Ref);
        }
        return None;
    }
    if descriptor.starts_with('[') && descriptor.len() >= 2 {
        if let Some(base) = strip_array_base_class(descriptor) {
            if is_forbidden_class(base) && !is_safe_granular_forbidden_owner(base) {
                return None;
            }
        }
        return Some(WideType::Ref);
    }
    None
}

pub(super) fn default_wide_value(ty: WideType) -> WideValue {
    match ty {
        WideType::Int => WideValue::Int(0),
        WideType::Long => WideValue::Long(0),
        WideType::Float => WideValue::Float(0.0),
        WideType::Double => WideValue::Double(0.0),
        WideType::Ref | WideType::Str => WideValue::Ref(0),
    }
}

pub(super) fn is_assignable_in_arena(
    actual: &str,
    target: &str,
    extra: Option<(&str, Option<&str>)>,
    arena: &HookArena,
) -> bool {
    if let Some(closure) = arena.active_closure.as_deref() {
        if closure.is_assignable(actual, target, extra) {
            return true;
        }
    }
    shim_surface().is_assignable_with_extra(actual, target, extra)
}

pub(super) fn field_descriptor_slot_width(descriptor: &str) -> Option<usize> {
    let bytes = descriptor.as_bytes();
    match *bytes.first()? {
        b'B' | b'C' | b'F' | b'I' | b'S' | b'Z' if bytes.len() == 1 => Some(1),
        b'D' | b'J' if bytes.len() == 1 => Some(2),
        b'L' if bytes.len() >= 3 && bytes.last() == Some(&b';') => Some(1),
        b'[' if bytes.len() >= 2 => Some(1),
        _ => None,
    }
}
