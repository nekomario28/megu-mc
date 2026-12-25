// SPDX-License-Identifier: LGPL-3.0-or-later
//! Hook-local arena: primitive arrays, arena value objects, and the handle space. Every
//! allocation is bounded and dies with the hook invocation — there is no heap growth path
//! and no way to leak a handle into a host call.

use super::*;

// ---------------------------------------------------------------------------
// Hook-local arena: primitive arrays and arena value objects
// ---------------------------------------------------------------------------

/// Element kind of one primitive or reference array.
///
/// The `boolean`/`byte`/`char`/`short` kinds exist because JVMS §6.5
/// `newarray` carries an `atype` byte for each of them and `baload`/`caload`/
/// `saload` widen their elements to `int`; storing through `bastore`/
/// `castore`/`sastore` narrows again exactly as the JVMS specifies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrayKind {
    /// `newarray` atype 4.
    Boolean,
    /// `newarray` atype 8.
    Byte,
    /// `newarray` atype 5.
    Char,
    /// `newarray` atype 9.
    Short,
    /// `newarray` atype 10.
    Int,
    /// `newarray` atype 6.
    Float,
    /// `newarray` atype 11.
    Long,
    /// `newarray` atype 7.
    Double,
    /// `anewarray` (element handles and string constants).
    Ref,
}

impl ArrayKind {
    /// The JVMS §6.5 `newarray` `atype` table, or `None` for a value the
    /// JVMS does not define (the instruction is then malformed).
    pub fn from_atype(atype: u8) -> Option<Self> {
        Some(match atype {
            4 => Self::Boolean,
            5 => Self::Char,
            6 => Self::Float,
            7 => Self::Double,
            8 => Self::Byte,
            9 => Self::Short,
            10 => Self::Int,
            11 => Self::Long,
            _ => return None,
        })
    }

    /// JVMS array element width in operand-stack slots (the value an
    /// `*aload` pushes and a `*astore` pops).
    pub fn value_width(self) -> usize {
        match self {
            Self::Long | Self::Double => 2,
            _ => 1,
        }
    }

    /// The element a freshly allocated array is filled with (JVMS §2.4).
    pub fn zero(self) -> WideValue {
        match self {
            Self::Boolean | Self::Byte | Self::Char | Self::Short | Self::Int => WideValue::Int(0),
            Self::Float => WideValue::Float(0.0),
            Self::Long => WideValue::Long(0),
            Self::Double => WideValue::Double(0.0),
            Self::Ref => WideValue::Ref(0),
        }
    }

    /// Narrow `value` to this element kind, exactly as the JVMS store
    /// instruction does (`bastore` truncates to `byte`, `castore` to
    /// `char`, `sastore` to `short`, and `bastore` on a `boolean[]` keeps
    /// the low bit). A value of the wrong operand kind is a type error,
    /// never a reinterpretation.
    pub fn coerce(self, value: &WideValue) -> Result<WideValue, VmError> {
        Ok(match (self, value) {
            (Self::Boolean, WideValue::Int(v)) => WideValue::Int(v & 1),
            (Self::Byte, WideValue::Int(v)) => WideValue::Int(i32::from(*v as i8)),
            (Self::Char, WideValue::Int(v)) => WideValue::Int(i32::from(*v as u16)),
            (Self::Short, WideValue::Int(v)) => WideValue::Int(i32::from(*v as i16)),
            (Self::Int, WideValue::Int(v)) => WideValue::Int(*v),
            (Self::Float, WideValue::Float(v)) => WideValue::Float(*v),
            (Self::Long, WideValue::Long(v)) => WideValue::Long(*v),
            (Self::Double, WideValue::Double(v)) => WideValue::Double(*v),
            (Self::Ref, value) if value.is_ref_kind() => value.clone(),
            _ => return Err(VmError::TypeMismatch("array element kind")),
        })
    }

    /// Operator-facing name, used in diagnostics only.
    pub fn name(self) -> &'static str {
        match self {
            Self::Boolean => "boolean[]",
            Self::Byte => "byte[]",
            Self::Char => "char[]",
            Self::Short => "short[]",
            Self::Int => "int[]",
            Self::Float => "float[]",
            Self::Long => "long[]",
            Self::Double => "double[]",
            Self::Ref => "Object[]",
        }
    }
}

/// One live value in a [`HookArena`].
#[derive(Clone, Debug, PartialEq)]
pub enum ArenaPayload {
    /// An allocation: `new <class>` reserves the slot and
    /// `invokespecial <init>` fills in the constructor record. The record
    /// carries the exact `(class, descriptor, arguments)` the bytecode
    /// passed, so nothing downstream has to guess a vanilla field layout.
    Object {
        /// Internal name of the class the bytecode allocated.
        class: String,
        /// The `<init>` descriptor once the constructor ran; `None` while
        /// the slot is still uninitialized.
        descriptor: Option<String>,
        /// Constructor arguments, in declaration order.
        args: Vec<WideValue>,
    },
    /// A primitive or reference array.
    Array {
        /// Element kind.
        kind: ArrayKind,
        /// Element JVM internal name for `anewarray` (`None` for primitive arrays).
        element_class: Option<String>,
        /// Elements, exactly `length` of them after allocation.
        elements: Vec<WideValue>,
    },
    /// A bounded closure created by `LambdaMetafactory` inside this hook.
    Lambda {
        /// Functional interface internal name (e.g. `java/util/function/Supplier`).
        sam_interface: String,
        /// Functional interface SAM method name (e.g. `get`).
        sam_method: String,
        /// Owner of the implementation method (same class or allowlisted host).
        impl_owner: String,
        /// Implementation method name.
        impl_name: String,
        /// Implementation method descriptor.
        impl_descriptor: String,
        /// Whether the implementation handle is `REF_invokeStatic`.
        impl_is_static: bool,
        /// Captured arguments bound at the `invokedynamic` site.
        captures: Vec<WideValue>,
    },
    /// A pure boxed primitive wrapper (`Integer.valueOf`, `Boolean.valueOf`,
    /// etc.) scoped to the hook-local arena.
    Boxed {
        /// Exact wrapper internal name (e.g. `java/lang/Integer`).
        class: &'static str,
        /// The wrapped scalar value.
        value: WideValue,
    },
    /// A bounded hook-local `List` (`ArrayList` / `LinkedList` / `List.of`).
    List {
        class: &'static str,
        items: Vec<WideValue>,
    },
    /// A bounded hook-local `Map` (`HashMap` / `LinkedHashMap` / `Map.of`).
    Map {
        class: &'static str,
        entries: Vec<(WideValue, WideValue)>,
    },
    /// A bounded hook-local `Set` (`HashSet` / `LinkedHashSet` / `Set.of`).
    Set {
        class: &'static str,
        items: Vec<WideValue>,
    },
    /// A bounded hook-local `Iterator` over a `List`, `Set`, or `Map` view.
    Iterator {
        items: Vec<WideValue>,
        index: usize,
        source: Option<u32>,
        last_removed: bool,
    },
    /// A bounded hook-local `java/util/Map$Entry` snapshot.
    MapEntry {
        key: WideValue,
        value: WideValue,
    },
    /// A bounded hook-local `java/lang/StringBuilder` (capped at `MAX_STRING_LEN`).
    StringBuilder {
        buf: String,
    },
    /// A bounded hook-local `java/util/Optional`.
    Optional {
        value: Option<WideValue>,
    },
    /// An arena-initialized `java/lang/Enum` instance.
    EnumInstance {
        class: String,
        name: String,
        ordinal: i32,
    },
    /// A non-reflective, interned class identity token (`ldc <Class>` / `Object.getClass()`).
    /// Supports identity, name, and non-reflective assignability checks only; all
    /// reflective `java/lang/Class` methods remain strictly forbidden.
    ClassToken {
        class: String,
    },
    /// A bounded hook-local `java/util/stream/Stream` (eagerly bounded at `MAX_ARENA_ARRAY_LEN`).
    Stream {
        items: Vec<WideValue>,
        consumed: bool,
    },
    /// A bounded hook-local `java/util/stream/IntStream`.
    IntStream {
        items: Vec<i32>,
        consumed: bool,
    },
    /// A bounded hook-local `java/util/stream/Collector`.
    Collector {
        kind: StreamCollectorKind,
    },
    /// A bounded hook-local `java/util/Comparator` built from `Comparator.*` helpers.
    Comparator {
        kind: ArenaComparatorKind,
    },
    /// A bounded hook-local pure logger sink (SLF4J / Log4j); writes only to the
    /// bounded per-hook log buffer, never to host IO.
    Logger {
        class: &'static str,
        name: String,
    },
    /// A bounded hook-local Mixin `CallbackInfo` / `CallbackInfoReturnable`.
    CallbackInfo {
        class: &'static str,
        id: String,
        cancellable: bool,
        cancelled: bool,
        has_return_value: bool,
        return_value: Option<WideValue>,
    },
    /// A bounded hook-local `com/mojang/serialization/DataResult`.
    DataResult {
        ok: Option<WideValue>,
        err: Option<String>,
    },
    /// A pure declarative `com/mojang/serialization` Codec / MapCodec / Products descriptor AST.
    Codec {
        class: &'static str,
        desc: CodecDescriptor,
    },
    /// A pure immutable JDK / Kotlin / logging singleton constant token.
    ConstToken {
        class: &'static str,
        tag: &'static str,
    },
    /// A bounded hook-local byte buffer (`java/nio/ByteBuffer`, Netty `ByteBuf`,
    /// `ByteArrayOutputStream`/`InputStream`, `DataInputStream`/`OutputStream`).
    ByteBuf {
        class: &'static str,
        bytes: Vec<u8>,
        reader_idx: usize,
        writer_idx: usize,
        big_endian: bool,
    },
    /// A bounded hook-local `AtomicInteger`/`AtomicLong`/`AtomicBoolean`/`AtomicReference`.
    Atomic {
        class: &'static str,
        value: WideValue,
    },
    /// A bounded hook-local `java/util/BitSet` (capped at 4096 bits).
    BitSet {
        bits: Vec<u64>,
    },
    /// A bounded hook-local `java/util/UUID`.
    Uuid {
        msb: i64,
        lsb: i64,
    },
    /// A bounded hook-local `java/util/regex/Pattern`.
    Pattern {
        regex: String,
    },
    /// A bounded hook-local `java/util/regex/Matcher`.
    Matcher {
        regex: String,
        text: String,
        pos: usize,
        last_start: i32,
        last_end: i32,
    },
    /// A bounded hook-local `java/util/StringJoiner`.
    StringJoiner {
        delimiter: String,
        prefix: String,
        suffix: String,
        parts: Vec<String>,
        empty_value: Option<String>,
    },
    /// A bounded hook-local `java/math/BigInteger` or `java/math/BigDecimal`.
    BigNum {
        class: &'static str,
        value: String,
    },
    /// A bounded hook-local `com/mojang/authlib/GameProfile`.
    GameProfile {
        id: Option<(i64, i64)>,
        name: String,
    },
    /// A hook-local instance of a class verified inside a [`VerifiedClassPool`].
    PoolObject {
        class: String,
        fields: BTreeMap<String, WideValue>,
    },
    /// A bounded hook-local single-threaded `java/lang/ThreadLocal`.
    ThreadLocal {
        value: Option<WideValue>,
        supplier: Option<WideValue>,
    },
    /// A pure immutable `java/time/Duration` represented in total nanoseconds.
    Duration {
        nanos: i128,
    },
    /// A pure immutable `java/math/MathContext`.
    MathContext {
        precision: i32,
        rounding_mode: String,
    },
    /// A bounded non-reflective `java/lang/StackWalker` reading only the VM's own call stack.
    StackWalker {
        retain_class_ref: bool,
    },
    /// A bounded static JAR-manifest `java/util/ServiceLoader` over verified pool providers.
    ServiceLoader {
        service: String,
        instances: Vec<u32>,
    },
    /// One `java/util/ServiceLoader$Provider` entry backed by a verified pool instance.
    ServiceProvider {
        class: String,
        instance: u32,
    },
    /// A bounded hook-local `com/google/common/cache/CacheBuilder`.
    CacheBuilder {
        max_size: Option<i64>,
    },
    /// A bounded hook-local `com/google/common/cache/Cache` or `LoadingCache`.
    GuavaCache {
        entries: Vec<(WideValue, WideValue)>,
        loader: Option<WideValue>,
    },
    /// A bounded pure in-memory `com/google/gson/GsonBuilder` or `com/google/gson/Gson`.
    Gson {
        class: &'static str,
        pretty_printing: bool,
        disable_html_escaping: bool,
        serialize_nulls: bool,
    },
    /// A bounded synchronous `java/util/concurrent/CompletableFuture` (zero threads/async).
    FutureVal {
        done: bool,
        value: WideValue,
        error: Option<u32>,
        cancelled: bool,
    },
    /// A bounded hook-local `java/util/stream/LongStream`.
    LongStream {
        items: Vec<i64>,
        consumed: bool,
    },
    /// A bounded hook-local `java/util/stream/DoubleStream`.
    DoubleStream {
        items: Vec<f64>,
        consumed: bool,
    },
    /// Deterministic single-thread read-only `java/lang/Thread` identity token.
    ThreadToken {
        name: String,
        id: i64,
    },
    /// Deterministic single-thread hook-local `ReentrantLock` / `ReentrantReadWriteLock`.
    ReentrantLock {
        class: &'static str,
        hold_count: u32,
    },
    /// Deterministic single-thread hook-local `java/util/concurrent/locks/StampedLock`.
    StampedLock {
        stamp: i64,
        read_holds: u32,
        write_locked: bool,
    },
    /// Pure immutable 32-bit ARGB `java/awt/Color` value object (no AWT/windowing).
    Color {
        argb: i32,
    },
    /// Bounded pure in-memory `DecimalFormat` / `NumberFormat` / `SimpleDateFormat`.
    DecimalFormat {
        class: &'static str,
        pattern: String,
        max_fraction_digits: usize,
        min_fraction_digits: usize,
        grouping: bool,
    },
    /// Pure immutable epoch-ms `java/util/Date` value object.
    DateVal {
        millis: i64,
    },
    /// Pure formatted Log4j `org/apache/logging/log4j/message/Message`.
    Log4jMessage {
        formatted: String,
    },
    /// Pure deterministic UTC-epoch `java/util/Calendar` / `GregorianCalendar`.
    CalendarVal {
        millis: i64,
        tz: String,
    },
    /// Pure immutable tuple (`oshi/util/tuples/Pair`, `Triplet`).
    Tuple {
        class: &'static str,
        items: Vec<WideValue>,
    },
    /// Pure hook-local in-memory character stream (`Reader` / `Writer` / `BufferedReader` /
    /// `BufferedWriter` / `InputStreamReader` / `OutputStreamWriter` / `PrintWriter`).
    TextStream {
        class: &'static str,
        buf: String,
        cursor: usize,
    },
    /// Pure immutable normalized POSIX path string (`java/nio/file/Path`, zero disk IO).
    PathValue {
        path: String,
    },
    /// Deterministic read-only `java/lang/Runtime` capability token (`availableProcessors` only).
    RuntimeToken,
    /// Non-reflective `java/lang/Package` metadata token (`Package.getName`).
    PackageToken {
        name: String,
    },
    /// Pure in-memory Unicode `java/text/BreakIterator` over a hook-local string.
    BreakIterator {
        mode: u8,
        text: String,
        boundaries: Vec<usize>,
        cursor: usize,
    },
    /// Deterministic single-thread hook-local `java/lang/ThreadLocal` cell.
    ThreadLocalCell {
        initial: Option<WideValue>,
        value: Option<WideValue>,
    },
    /// Bounded hook-local `java/util/stream/Stream$Builder`.
    StreamBuilder {
        items: Vec<WideValue>,
        built: bool,
    },
    /// Pure in-memory `java/time/format/DateTimeFormatter`.
    DateTimeFormatter {
        pattern: String,
    },
    /// Pure immutable RFC 3986 `java/net/URI` string value object (zero network/DNS/URL-open).
    UriValue {
        raw: String,
    },
    /// Pure immutable JVM descriptor `org/objectweb/asm/Type` wrapper (ASM class/method writers stay forbidden).
    AsmType {
        descriptor: String,
    },
    /// Closed-JAR immutable `java/util/ResourceBundle` parsed from registered `.properties` resources.
    ResourceBundleVal {
        base_name: String,
        entries: BTreeMap<String, String>,
    },
    /// Immutable classfile `RuntimeVisibleAnnotations` proxy (zero reflection).
    AnnotationProxy {
        annotation_class: String,
        values: BTreeMap<String, AnnotationValue>,
    },
    /// Deterministic single-thread hook-local `com/google/common/util/concurrent/AtomicDouble`.
    AtomicDoubleCell {
        value: f64,
    },
}

/// Immutable scalar/array element value parsed from JVMS §4.7.16
/// `RuntimeVisibleAnnotations` / §4.7.22 `AnnotationDefault` attributes.
#[derive(Clone, Debug, PartialEq)]
pub enum AnnotationValue {
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Str(String),
    Enum(String, String),
    Class(String),
    Array(Vec<AnnotationValue>),
}

/// Supported pure `java/util/stream/Collectors` collector descriptors.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamCollectorKind {
    ToList,
    ToUnmodifiableList,
    ToSet,
    ToUnmodifiableSet,
    Joining {
        delimiter: String,
        prefix: String,
        suffix: String,
    },
    ToMap {
        key_fn: WideValue,
        val_fn: WideValue,
        merge_fn: Option<WideValue>,
    },
    GroupingBy {
        classifier: WideValue,
        downstream: Option<Box<StreamCollectorKind>>,
    },
    Mapping {
        mapper: WideValue,
        downstream: Box<StreamCollectorKind>,
    },
    PartitioningBy {
        predicate: WideValue,
    },
    Counting,
    CollectingAndThen {
        downstream: Box<StreamCollectorKind>,
        finisher: WideValue,
    },
    Custom {
        supplier: WideValue,
        accumulator: WideValue,
        finisher: Option<WideValue>,
    },
}

/// Supported pure `java/util/Comparator` descriptors.
#[derive(Clone, Debug, PartialEq)]
pub enum ArenaComparatorKind {
    Natural,
    Reverse,
    KeyExtractor { key_fn: WideValue, reversed: bool },
    IntKeyExtractor { key_fn: WideValue, reversed: bool },
}

/// Pure declarative `com/mojang/serialization` Codec descriptor tree built inside `HookArena`.
#[derive(Clone, Debug, PartialEq)]
pub enum CodecDescriptor {
    Primitive(&'static str),
    Field {
        name: String,
        inner: Box<CodecDescriptor>,
        optional: bool,
        default_val: Option<WideValue>,
    },
    ForGetter {
        codec: Box<CodecDescriptor>,
        getter: WideValue,
    },
    ListOf(Box<CodecDescriptor>),
    Xmap {
        inner: Box<CodecDescriptor>,
        to_fn: WideValue,
        from_fn: WideValue,
    },
    Unit(WideValue),
    RecordBuilderInstance,
    RecordGroup(Vec<CodecDescriptor>),
    RecordApplied {
        fields: Vec<CodecDescriptor>,
        ctor: WideValue,
    },
    CodecView(Box<CodecDescriptor>),
}

impl ArenaPayload {
    /// Class name for an object, lambda, boxed wrapper, or collection; `None` for an array.
    pub fn class(&self) -> Option<&str> {
        match self {
            Self::Object { class, .. } => Some(class.as_str()),
            Self::Lambda { sam_interface, .. } => Some(sam_interface.as_str()),
            Self::Boxed { class, .. }
            | Self::List { class, .. }
            | Self::Map { class, .. }
            | Self::Set { class, .. }
            | Self::Logger { class, .. }
            | Self::CallbackInfo { class, .. }
            | Self::Codec { class, .. }
            | Self::ConstToken { class, .. }
            | Self::ByteBuf { class, .. }
            | Self::Atomic { class, .. }
            | Self::BigNum { class, .. } => Some(*class),
            Self::Iterator { .. } => Some("java/util/Iterator"),
            Self::MapEntry { .. } => Some("java/util/Map$Entry"),
            Self::StringBuilder { .. } => Some("java/lang/StringBuilder"),
            Self::Optional { .. } => Some("java/util/Optional"),
            Self::EnumInstance { class, .. } | Self::PoolObject { class, .. } => {
                Some(class.as_str())
            }
            Self::ClassToken { .. } => Some("java/lang/Class"),
            Self::Stream { .. } => Some("java/util/stream/Stream"),
            Self::IntStream { .. } => Some("java/util/stream/IntStream"),
            Self::Collector { .. } => Some("java/util/stream/Collector"),
            Self::Comparator { .. } => Some("java/util/Comparator"),
            Self::DataResult { .. } => Some("com/mojang/serialization/DataResult"),
            Self::BitSet { .. } => Some("java/util/BitSet"),
            Self::Uuid { .. } => Some("java/util/UUID"),
            Self::Pattern { .. } => Some("java/util/regex/Pattern"),
            Self::Matcher { .. } => Some("java/util/regex/Matcher"),
            Self::StringJoiner { .. } => Some("java/util/StringJoiner"),
            Self::GameProfile { .. } => Some("com/mojang/authlib/GameProfile"),
            Self::ThreadLocal { .. } => Some("java/lang/ThreadLocal"),
            Self::Duration { .. } => Some("java/time/Duration"),
            Self::MathContext { .. } => Some("java/math/MathContext"),
            Self::StackWalker { .. } => Some("java/lang/StackWalker"),
            Self::ServiceLoader { .. } => Some("java/util/ServiceLoader"),
            Self::ServiceProvider { .. } => Some("java/util/ServiceLoader$Provider"),
            Self::CacheBuilder { .. } => Some("com/google/common/cache/CacheBuilder"),
            Self::GuavaCache { loader, .. } => Some(if loader.is_some() {
                "com/google/common/cache/LoadingCache"
            } else {
                "com/google/common/cache/Cache"
            }),
            Self::Gson { class, .. }
            | Self::ReentrantLock { class, .. }
            | Self::DecimalFormat { class, .. } => Some(*class),
            Self::StampedLock { .. } => Some("java/util/concurrent/locks/StampedLock"),
            Self::FutureVal { .. } => Some("java/util/concurrent/CompletableFuture"),
            Self::LongStream { .. } => Some("java/util/stream/LongStream"),
            Self::DoubleStream { .. } => Some("java/util/stream/DoubleStream"),
            Self::ThreadToken { .. } => Some("java/lang/Thread"),
            Self::Color { .. } => Some("java/awt/Color"),
            Self::DateVal { .. } => Some("java/util/Date"),
            Self::Log4jMessage { .. } => Some("org/apache/logging/log4j/message/Message"),
            Self::CalendarVal { .. } => Some("java/util/GregorianCalendar"),
            Self::Tuple { class, .. } | Self::TextStream { class, .. } => Some(*class),
            Self::PathValue { .. } => Some("java/nio/file/Path"),
            Self::RuntimeToken => Some("java/lang/Runtime"),
            Self::PackageToken { .. } => Some("java/lang/Package"),
            Self::BreakIterator { .. } => Some("java/text/BreakIterator"),
            Self::ThreadLocalCell { .. } => Some("java/lang/ThreadLocal"),
            Self::StreamBuilder { .. } => Some("java/util/stream/Stream$Builder"),
            Self::DateTimeFormatter { .. } => Some("java/time/format/DateTimeFormatter"),
            Self::UriValue { .. } => Some("java/net/URI"),
            Self::AsmType { .. } => Some("org/objectweb/asm/Type"),
            Self::ResourceBundleVal { .. } => Some("java/util/ResourceBundle"),
            Self::AnnotationProxy {
                annotation_class, ..
            } => Some(annotation_class.as_str()),
            Self::AtomicDoubleCell { .. } => {
                Some("com/google/common/util/concurrent/AtomicDouble")
            }
            Self::Array { .. } => None,
        }
    }

    /// Exact JVM internal class/array name used by `checkcast`/`instanceof`.
    pub fn runtime_class(&self) -> Cow<'_, str> {
        match self {
            Self::Object { class, .. } => Cow::Borrowed(class.as_str()),
            Self::Lambda { sam_interface, .. } => Cow::Borrowed(sam_interface.as_str()),
            Self::Boxed { class, .. }
            | Self::List { class, .. }
            | Self::Map { class, .. }
            | Self::Set { class, .. }
            | Self::Logger { class, .. }
            | Self::CallbackInfo { class, .. }
            | Self::Codec { class, .. }
            | Self::ConstToken { class, .. }
            | Self::ByteBuf { class, .. }
            | Self::Atomic { class, .. }
            | Self::BigNum { class, .. }
            | Self::Gson { class, .. }
            | Self::ReentrantLock { class, .. }
            | Self::DecimalFormat { class, .. } => Cow::Borrowed(*class),
            Self::StampedLock { .. } => Cow::Borrowed("java/util/concurrent/locks/StampedLock"),
            Self::Iterator { .. } => Cow::Borrowed("java/util/Iterator"),
            Self::MapEntry { .. } => Cow::Borrowed("java/util/Map$Entry"),
            Self::StringBuilder { .. } => Cow::Borrowed("java/lang/StringBuilder"),
            Self::Optional { .. } => Cow::Borrowed("java/util/Optional"),
            Self::EnumInstance { class, .. } | Self::PoolObject { class, .. } => {
                Cow::Borrowed(class.as_str())
            }
            Self::ClassToken { .. } => Cow::Borrowed("java/lang/Class"),
            Self::Stream { .. } => Cow::Borrowed("java/util/stream/Stream"),
            Self::IntStream { .. } => Cow::Borrowed("java/util/stream/IntStream"),
            Self::LongStream { .. } => Cow::Borrowed("java/util/stream/LongStream"),
            Self::DoubleStream { .. } => Cow::Borrowed("java/util/stream/DoubleStream"),
            Self::Collector { .. } => Cow::Borrowed("java/util/stream/Collector"),
            Self::Comparator { .. } => Cow::Borrowed("java/util/Comparator"),
            Self::DataResult { .. } => Cow::Borrowed("com/mojang/serialization/DataResult"),
            Self::BitSet { .. } => Cow::Borrowed("java/util/BitSet"),
            Self::Uuid { .. } => Cow::Borrowed("java/util/UUID"),
            Self::Pattern { .. } => Cow::Borrowed("java/util/regex/Pattern"),
            Self::Matcher { .. } => Cow::Borrowed("java/util/regex/Matcher"),
            Self::StringJoiner { .. } => Cow::Borrowed("java/util/StringJoiner"),
            Self::GameProfile { .. } => Cow::Borrowed("com/mojang/authlib/GameProfile"),
            Self::ThreadLocal { .. } => Cow::Borrowed("java/lang/ThreadLocal"),
            Self::Duration { .. } => Cow::Borrowed("java/time/Duration"),
            Self::MathContext { .. } => Cow::Borrowed("java/math/MathContext"),
            Self::StackWalker { .. } => Cow::Borrowed("java/lang/StackWalker"),
            Self::ServiceLoader { .. } => Cow::Borrowed("java/util/ServiceLoader"),
            Self::ServiceProvider { .. } => Cow::Borrowed("java/util/ServiceLoader$Provider"),
            Self::CacheBuilder { .. } => Cow::Borrowed("com/google/common/cache/CacheBuilder"),
            Self::GuavaCache { loader, .. } => Cow::Borrowed(if loader.is_some() {
                "com/google/common/cache/LoadingCache"
            } else {
                "com/google/common/cache/Cache"
            }),
            Self::FutureVal { .. } => Cow::Borrowed("java/util/concurrent/CompletableFuture"),
            Self::ThreadToken { .. } => Cow::Borrowed("java/lang/Thread"),
            Self::Color { .. } => Cow::Borrowed("java/awt/Color"),
            Self::DateVal { .. } => Cow::Borrowed("java/util/Date"),
            Self::Log4jMessage { .. } => Cow::Borrowed("org/apache/logging/log4j/message/Message"),
            Self::CalendarVal { .. } => Cow::Borrowed("java/util/GregorianCalendar"),
            Self::Tuple { class, .. } | Self::TextStream { class, .. } => Cow::Borrowed(*class),
            Self::PathValue { .. } => Cow::Borrowed("java/nio/file/Path"),
            Self::RuntimeToken => Cow::Borrowed("java/lang/Runtime"),
            Self::PackageToken { .. } => Cow::Borrowed("java/lang/Package"),
            Self::BreakIterator { .. } => Cow::Borrowed("java/text/BreakIterator"),
            Self::ThreadLocalCell { .. } => Cow::Borrowed("java/lang/ThreadLocal"),
            Self::StreamBuilder { .. } => Cow::Borrowed("java/util/stream/Stream$Builder"),
            Self::DateTimeFormatter { .. } => Cow::Borrowed("java/time/format/DateTimeFormatter"),
            Self::UriValue { .. } => Cow::Borrowed("java/net/URI"),
            Self::AsmType { .. } => Cow::Borrowed("org/objectweb/asm/Type"),
            Self::ResourceBundleVal { .. } => Cow::Borrowed("java/util/ResourceBundle"),
            Self::AnnotationProxy {
                annotation_class, ..
            } => Cow::Owned(annotation_class.clone()),
            Self::AtomicDoubleCell { .. } => {
                Cow::Borrowed("com/google/common/util/concurrent/AtomicDouble")
            }
            Self::Array {
                kind,
                element_class,
                ..
            } => match kind {
                ArrayKind::Boolean => Cow::Borrowed("[Z"),
                ArrayKind::Byte => Cow::Borrowed("[B"),
                ArrayKind::Char => Cow::Borrowed("[C"),
                ArrayKind::Short => Cow::Borrowed("[S"),
                ArrayKind::Int => Cow::Borrowed("[I"),
                ArrayKind::Float => Cow::Borrowed("[F"),
                ArrayKind::Long => Cow::Borrowed("[J"),
                ArrayKind::Double => Cow::Borrowed("[D"),
                ArrayKind::Ref => match element_class.as_deref() {
                    Some(elem) if elem.starts_with('[') => Cow::Owned(format!("[{elem}")),
                    Some(elem) => Cow::Owned(format!("[L{elem};")),
                    None => Cow::Borrowed("[Ljava/lang/Object;"),
                },
            },
        }
    }

    /// Declared `<init>` descriptor, `None` before the constructor ran (or
    /// for an array/lambda/boxed primitive/collection).
    pub fn ctor_descriptor(&self) -> Option<&str> {
        match self {
            Self::Object { descriptor, .. } => descriptor.as_deref(),
            _ => None,
        }
    }
}

/// High bit of a [`HookArena`] handle. Host handles never set it (the VM
/// rejects a host handle that does), so an arena value stays distinguishable
/// from a live engine object at every seam.
pub const ARENA_HANDLE_TAG: u32 = 0x8000_0000;

/// Largest number of live arena values in one hook execution.
pub const MAX_ARENA_OBJECTS: usize = 64;

/// Largest element count of one arena array.
pub const MAX_ARENA_ARRAY_LEN: usize = 256;

/// Largest number of hook-local log sink entries retained per hook execution.
pub const MAX_HOOK_LOG_MESSAGES: usize = 16;

/// `true` when `handle` names a hook-local arena value rather than a host
/// handle (`0` is `null` and is neither).
pub fn is_arena_handle(handle: u32) -> bool {
    handle != 0 && handle & ARENA_HANDLE_TAG != 0
}

/// The bounded hook-local arena an execution allocates from.
///
/// Every value is reachable only through a tagged [`ARENA_HANDLE_TAG`]
/// handle: the array/object state lives here, never in the operand stack and
/// never in host state, so an allocation cannot forge an engine object. The
/// arena is bounded by [`MAX_ARENA_OBJECTS`]/[`MAX_ARENA_ARRAY_LEN`] and
/// never reuses a slot, so a stale handle can never alias a fresh value.
#[derive(Clone, Debug, Default)]
pub struct HookArena {
    pub(super) slots: Vec<Option<ArenaPayload>>,
    pub(super) log_messages: Vec<String>,
    pub(super) monitors: BTreeMap<u32, u32>,
    pub(super) pool_statics: BTreeMap<(String, String), WideValue>,
    pub(super) host_field_overlays: BTreeMap<(u32, String), WideValue>,
    pub(super) active_closure: Option<std::sync::Arc<VerifiedPoolClosure>>,
    pub(super) call_stack: Vec<String>,
}

impl PartialEq for HookArena {
    fn eq(&self, other: &Self) -> bool {
        self.slots == other.slots
            && self.log_messages == other.log_messages
            && self.monitors == other.monitors
            && self.pool_statics == other.pool_statics
            && self.host_field_overlays == other.host_field_overlays
    }
}

impl HookArena {
    /// A new, empty arena.
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            log_messages: Vec::new(),
            monitors: BTreeMap::new(),
            pool_statics: BTreeMap::new(),
            host_field_overlays: BTreeMap::new(),
            active_closure: None,
            call_stack: Vec::new(),
        }
    }

    pub(super) fn monitor_enter(&mut self, handle: u32) -> Result<(), VmError> {
        if handle == 0 {
            return Err(VmError::IllegalMonitorState("monitorenter on null"));
        }
        let depth = self.monitors.entry(handle).or_insert(0);
        if *depth >= 64 {
            return Err(VmError::IllegalMonitorState("reentrant monitor depth exceeded"));
        }
        *depth += 1;
        Ok(())
    }

    pub(super) fn monitor_exit(&mut self, handle: u32) -> Result<(), VmError> {
        if handle == 0 {
            return Err(VmError::IllegalMonitorState("monitorexit on null"));
        }
        match self.monitors.get_mut(&handle) {
            Some(depth) if *depth > 1 => {
                *depth -= 1;
                Ok(())
            }
            Some(depth) if *depth == 1 => {
                self.monitors.remove(&handle);
                Ok(())
            }
            _ => Err(VmError::IllegalMonitorState(
                "monitorexit without matching monitorenter",
            )),
        }
    }

    pub(super) fn monitor_total_depth(&self) -> u32 {
        self.monitors.values().copied().sum()
    }

    pub(super) fn alloc_pool_object(&mut self, class: &str) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::PoolObject {
            class: class.to_string(),
            fields: BTreeMap::new(),
        })
    }

    pub(super) fn alloc_byte_buf(&mut self, class: &'static str, bytes: Vec<u8>) -> Result<u32, VmError> {
        if bytes.len() > MAX_STRING_LEN {
            return Err(VmError::ArenaExhausted("arena byte buffer cap"));
        }
        let writer_idx = bytes.len();
        self.alloc(ArenaPayload::ByteBuf {
            class,
            bytes,
            reader_idx: 0,
            writer_idx,
            big_endian: true,
        })
    }

    pub(super) fn alloc_uuid(&mut self, msb: i64, lsb: i64) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Uuid { msb, lsb })
    }

    /// Bounded per-hook logger messages captured by SLF4J/Log4j sinks.
    pub fn log_messages(&self) -> &[String] {
        &self.log_messages
    }

    pub(super) fn record_log(&mut self, msg: String) {
        if self.log_messages.len() < MAX_HOOK_LOG_MESSAGES {
            let truncated = if msg.len() > MAX_STRING_LEN {
                let mut end = MAX_STRING_LEN;
                while end > 0 && !msg.is_char_boundary(end) {
                    end -= 1;
                }
                msg[..end].to_string()
            } else {
                msg
            };
            self.log_messages.push(truncated);
        }
    }

    /// Intern one non-reflective `ClassToken` so `Foo.class == Foo.class` and
    /// `a.getClass() == b.getClass()` preserve Java identity semantics.
    pub(super) fn intern_class_token(&mut self, class: &str) -> Result<u32, VmError> {
        for (idx, slot) in self.slots.iter().enumerate() {
            if let Some(ArenaPayload::ClassToken { class: existing }) = slot {
                if existing == class {
                    return Ok(ARENA_HANDLE_TAG | (idx as u32 + 1));
                }
            }
        }
        self.alloc(ArenaPayload::ClassToken {
            class: class.to_string(),
        })
    }

    pub(super) fn alloc_stream(&mut self, items: Vec<WideValue>) -> Result<u32, VmError> {
        if items.len() > MAX_ARENA_ARRAY_LEN {
            return Err(VmError::ArenaExhausted("arena stream element cap"));
        }
        self.alloc(ArenaPayload::Stream {
            items,
            consumed: false,
        })
    }

    pub(super) fn alloc_int_stream(&mut self, items: Vec<i32>) -> Result<u32, VmError> {
        if items.len() > MAX_ARENA_ARRAY_LEN {
            return Err(VmError::ArenaExhausted("arena int-stream element cap"));
        }
        self.alloc(ArenaPayload::IntStream {
            items,
            consumed: false,
        })
    }

    pub(super) fn alloc_collector(&mut self, kind: StreamCollectorKind) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Collector { kind })
    }

    pub(super) fn alloc_comparator(&mut self, kind: ArenaComparatorKind) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Comparator { kind })
    }

    pub(super) fn alloc_logger(&mut self, class: &'static str, name: String) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Logger { class, name })
    }

    pub(super) fn alloc_data_result(
        &mut self,
        ok: Option<WideValue>,
        err: Option<String>,
    ) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::DataResult { ok, err })
    }

    pub(super) fn alloc_codec(&mut self, class: &'static str, desc: CodecDescriptor) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Codec { class, desc })
    }

    pub(super) fn alloc_const_token(&mut self, class: &'static str, tag: &'static str) -> Result<u32, VmError> {
        for (idx, slot) in self.slots.iter().enumerate() {
            if let Some(ArenaPayload::ConstToken { class: c, tag: t }) = slot {
                if *c == class && *t == tag {
                    return Ok(ARENA_HANDLE_TAG | (idx as u32 + 1));
                }
            }
        }
        self.alloc(ArenaPayload::ConstToken { class, tag })
    }

    /// Reserve one slot for `payload`, returning its tagged handle.
    pub(super) fn alloc(&mut self, payload: ArenaPayload) -> Result<u32, VmError> {
        if self.live() >= MAX_ARENA_OBJECTS {
            return Err(VmError::ArenaExhausted("arena object cap"));
        }
        self.slots.push(Some(payload));
        // `slots.len() >= 1`, and the index is < MAX_ARENA_OBJECTS, so the
        // tagged handle never overflows.
        Ok(ARENA_HANDLE_TAG | self.slots.len() as u32)
    }

    /// Allocate a not-yet-constructed object slot for `class`.
    pub(super) fn alloc_object(&mut self, class: &str) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Object {
            class: class.to_string(),
            descriptor: None,
            args: Vec::new(),
        })
    }

    /// Allocate a new array of `kind` with `count` zeroed elements.
    pub(super) fn alloc_array(
        &mut self,
        kind: ArrayKind,
        element_class: Option<String>,
        count: usize,
    ) -> Result<u32, VmError> {
        if count > MAX_ARENA_ARRAY_LEN {
            return Err(VmError::ArenaExhausted("arena array element cap"));
        }
        let elements = vec![kind.zero(); count];
        self.alloc(ArenaPayload::Array {
            kind,
            element_class,
            elements,
        })
    }

    /// Allocate one bounded lambda closure handle in the arena.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn alloc_lambda(
        &mut self,
        sam_interface: String,
        sam_method: String,
        impl_owner: String,
        impl_name: String,
        impl_descriptor: String,
        impl_is_static: bool,
        captures: Vec<WideValue>,
    ) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Lambda {
            sam_interface,
            sam_method,
            impl_owner,
            impl_name,
            impl_descriptor,
            impl_is_static,
            captures,
        })
    }

    /// Allocate one pure boxed primitive wrapper in the arena.
    pub(super) fn alloc_boxed(&mut self, class: &'static str, value: WideValue) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Boxed { class, value })
    }

    pub(super) fn alloc_list(&mut self, class: &'static str, items: Vec<WideValue>) -> Result<u32, VmError> {
        if items.len() > MAX_ARENA_ARRAY_LEN {
            return Err(VmError::ArenaExhausted("arena list element cap"));
        }
        self.alloc(ArenaPayload::List { class, items })
    }

    pub(super) fn alloc_map(
        &mut self,
        class: &'static str,
        entries: Vec<(WideValue, WideValue)>,
    ) -> Result<u32, VmError> {
        if entries.len() > MAX_ARENA_ARRAY_LEN {
            return Err(VmError::ArenaExhausted("arena map entry cap"));
        }
        self.alloc(ArenaPayload::Map { class, entries })
    }

    pub(super) fn alloc_set(&mut self, class: &'static str, items: Vec<WideValue>) -> Result<u32, VmError> {
        if items.len() > MAX_ARENA_ARRAY_LEN {
            return Err(VmError::ArenaExhausted("arena set element cap"));
        }
        self.alloc(ArenaPayload::Set { class, items })
    }

    pub(super) fn alloc_iterator(
        &mut self,
        items: Vec<WideValue>,
        source: Option<u32>,
    ) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Iterator {
            items,
            index: 0,
            source,
            last_removed: true,
        })
    }

    pub(super) fn alloc_map_entry(&mut self, key: WideValue, value: WideValue) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::MapEntry { key, value })
    }

    pub(super) fn alloc_optional(&mut self, value: Option<WideValue>) -> Result<u32, VmError> {
        self.alloc(ArenaPayload::Optional { value })
    }

    /// Resolve one handle allocated by this arena.
    pub fn get(&self, handle: u32) -> Option<&ArenaPayload> {
        if !is_arena_handle(handle) {
            return None;
        }
        let index = (handle & !ARENA_HANDLE_TAG) as usize;
        self.slots.get(index.checked_sub(1)?)?.as_ref()
    }

    /// Resolve one handle mutably.
    pub fn get_mut(&mut self, handle: u32) -> Option<&mut ArenaPayload> {
        if !is_arena_handle(handle) {
            return None;
        }
        let index = (handle & !ARENA_HANDLE_TAG) as usize;
        self.slots.get_mut(index.checked_sub(1)?)?.as_mut()
    }

    /// Number of live values.
    pub fn live(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    /// `true` when nothing was allocated.
    pub fn is_empty(&self) -> bool {
        self.live() == 0
    }

    /// Every live `(handle, payload)` pair, in allocation order.
    pub fn entries(&self) -> impl Iterator<Item = (u32, &ArenaPayload)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                slot.as_ref()
                    .map(|payload| (ARENA_HANDLE_TAG | (index as u32 + 1), payload))
            })
    }
}
