// SPDX-License-Identifier: LGPL-3.0-or-later
//! The `SubsetVmHost` bridge surface and the forbidden-class predicate ladder: which owners
//! a host call may name, and which ones fail closed before execution.

use super::*;

// ---------------------------------------------------------------------------
// Host calls
// ---------------------------------------------------------------------------

/// The complete host-call allowlist. Every `invoke*` instruction in a
/// verified method resolves to exactly one of these; anything else is a
/// verification failure. Static kinds take only their declared
/// parameters; the instance kinds take their receiver as `args[0]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostCallKind {
    /// `player.getHealth()F` → `Float`.
    PlayerGetHealth,
    /// `player.setHealth(F)V`.
    PlayerSetHealth,
    /// `player.sendMessage(Ljava/lang/String;)V`.
    PlayerSendMessage,
    /// `player.giveItem(Ljava/lang/String;I)V` — item id + count.
    PlayerGiveItem,
    /// `level.getBlockId(III)Ljava/lang/String;` → block id `Str`.
    LevelGetBlock,
    /// `level.setBlock(IIILjava/lang/String;)V` — x, y, z, block id.
    LevelSetBlock,
    /// `event.getDamage()F` → `Float`.
    EventGetDamage,
    /// `event.setDamage(F)V`.
    EventSetDamage,
    /// `event.cancel()V`.
    EventCancel,
    /// `event.getPlayer()L.../Player;` → `Ref` (NeoForge 1.21.1
    /// player-causal events: `BreakEvent`, `RightClickBlock`, ...).
    EventGetPlayer,
    /// `event.getEntity()L.../Entity;` → `Ref` (`EntityJoinLevelEvent`,
    /// `LivingDeathEvent`, `LivingDamageEvent$Pre`, ...).
    EventGetEntity,
    /// `event.getLevel()L.../Level(Accessor)?;` → `Ref`.
    EventGetLevel,
    /// `event.getPos()Lnet/minecraft/core/BlockPos;` → `Ref`.
    EventGetPos,
    /// `event.getState()L.../BlockState;` → `Ref`.
    EventGetBlockState,
    /// `event.getServer()Lnet/minecraft/server/MinecraftServer;` → `Ref`
    /// (`ServerTickEvent$Pre`/`$Post`).
    EventGetServer,
    /// `event.getDispatcher()Lcom/mojang/brigadier/CommandDispatcher;` →
    /// `Ref` (`RegisterCommandsEvent`).
    EventGetDispatcher,
    /// `event.isCanceled()Z` → `Int` (NeoForge `ICancellableEvent`).
    EventIsCanceled,
    /// `event.setCanceled(Z)V` (NeoForge `ICancellableEvent`).
    EventSetCanceled,
    /// `Math.max(FF)F` / `Mth.max(FF)F` → `Float`.
    MathMaxFloat,
    /// `Math.min(FF)F` / `Mth.min(FF)F` → `Float`.
    MathMinFloat,
    /// `Mth.clamp(FFF)F` → `Float`.
    MathClampFloat,
}

/// Signature of one [`HostCallKind`] in [`VmType`] terms.
pub struct HostSig {
    /// `Some(VmType::Ref)` for instance (virtual/interface) calls.
    pub receiver: Option<VmType>,
    /// Declared parameters, left-to-right push order.
    pub params: &'static [VmType],
    /// `Some` when the call pushes a result.
    pub result: Option<VmType>,
}

impl HostCallKind {
    /// The VM-level signature used for both stack-effect verification
    /// and run-time type checking of arguments and results.
    pub fn signature(self) -> HostSig {
        match self {
            Self::PlayerGetHealth => HostSig {
                receiver: Some(RT),
                params: &[],
                result: Some(FT),
            },
            Self::PlayerSetHealth => HostSig {
                receiver: Some(RT),
                params: &[FT],
                result: None,
            },
            Self::PlayerSendMessage => HostSig {
                receiver: Some(RT),
                params: &[ST],
                result: None,
            },
            Self::PlayerGiveItem => HostSig {
                receiver: Some(RT),
                params: &[ST, IT],
                result: None,
            },
            Self::LevelGetBlock => HostSig {
                receiver: Some(RT),
                params: &[IT, IT, IT],
                result: Some(ST),
            },
            Self::LevelSetBlock => HostSig {
                receiver: Some(RT),
                params: &[IT, IT, IT, ST],
                result: None,
            },
            Self::EventGetDamage => HostSig {
                receiver: Some(RT),
                params: &[],
                result: Some(FT),
            },
            Self::EventSetDamage => HostSig {
                receiver: Some(RT),
                params: &[FT],
                result: None,
            },
            Self::EventCancel => HostSig {
                receiver: Some(RT),
                params: &[],
                result: None,
            },
            Self::EventGetPlayer
            | Self::EventGetEntity
            | Self::EventGetLevel
            | Self::EventGetPos
            | Self::EventGetBlockState
            | Self::EventGetServer
            | Self::EventGetDispatcher => HostSig {
                receiver: Some(RT),
                params: &[],
                result: Some(RT),
            },
            Self::EventIsCanceled => HostSig {
                receiver: Some(RT),
                params: &[],
                result: Some(IT),
            },
            Self::EventSetCanceled => HostSig {
                receiver: Some(RT),
                params: &[IT],
                result: None,
            },
            Self::MathMaxFloat | Self::MathMinFloat => HostSig {
                receiver: None,
                params: &[FT, FT],
                result: Some(FT),
            },
            Self::MathClampFloat => HostSig {
                receiver: None,
                params: &[FT, FT, FT],
                result: Some(FT),
            },
        }
    }
}

/// Class families that are forbidden outright, checked before the
/// allowlist so the error names the attack rather than "not found".
/// Match is exact-name or `prefix/` — `java/lang/Runtime` covers
/// `java/lang/Runtime` itself but not `java/lang/RuntimePermission`
/// (denied anyway by the allowlist catch-all).
pub(super) const FORBIDDEN_CLASS_PREFIXES: &[&str] = &[
    "java/lang/reflect/",
    "java/lang/invoke/",
    "java/lang/classfile/",
    "java/lang/foreign/",
    "java/lang/Class",
    "java/lang/ClassLoader",
    "java/lang/ClassValue",
    "java/lang/Module",
    "java/lang/Runtime",
    "java/lang/Process",
    "java/lang/ProcessBuilder",
    "java/lang/ProcessHandle",
    "java/lang/System",
    "java/lang/Thread",
    "java/lang/ThreadGroup",
    "java/lang/InheritableThreadLocal",
    "java/lang/SecurityManager",
    "java/lang/Compiler",
    "java/lang/Package",
    "java/io/",
    "java/nio/",
    "java/net/",
    "java/sql/",
    "java/security/",
    "javax/",
    "sun/",
    "com/sun/",
    "jdk/",
    "org/w3c/",
    "org/xml/",
];

pub(super) fn is_forbidden_class(internal: &str) -> bool {
    FORBIDDEN_CLASS_PREFIXES.iter().any(|p| {
        if p.ends_with('/') {
            internal.starts_with(p)
        } else {
            internal == *p
                || internal
                    .strip_prefix(p)
                    .is_some_and(|rest| rest.starts_with('$'))
        }
    })
}

/// `true` when `internal` names a class family the subset VM forbids
/// outright (reflection, process/OS/IO/network, `sun.misc.Unsafe`, JNDI,
/// class-file/foreign APIs, ...). Exposed so static extractors apply the
/// exact same boundary instead of re-deriving it.
pub fn is_forbidden_host_class(internal: &str) -> bool {
    is_forbidden_class(internal)
}

/// Authoritative `Dist.CLIENT`-only JVM package boundaries (stripped from
/// `minecraft_server.jar` by Mojang / NeoForge / Fabric). Never overrides
/// [`is_forbidden_class`]; used to lower server-unreachable client calls to
/// fail-closed [`Insn::ClientOnlyTrap`] (JVMS §5.4.3).
pub fn is_client_only_internal_class(internal: &str) -> bool {
    // NeoForge exposes `ModelData` / `ModelProperty` via `IBlockEntityExtension.getModelData()`
    // on both client and dedicated server; model generators are datagen-only, not runtime client.
    if internal.starts_with("net/neoforged/neoforge/client/model/data/")
        || internal.starts_with("net/neoforged/neoforge/client/model/generators/")
    {
        return false;
    }
    const CLIENT_PREFIXES: &[&str] = &[
        "net/minecraft/client/",
        "com/mojang/blaze3d/",
        "com/mojang/realmsclient/",
        "org/lwjgl/",
        "net/neoforged/neoforge/client/",
        "net/minecraftforge/client/",
        "net/fabricmc/fabric/api/client/",
        "net/fabricmc/fabric/mixin/client/",
        "me/jellysquid/mods/sodium/client/",
        "net/caffeinemc/mods/sodium/client/",
        "net/irisshaders/iris/",
    ];
    CLIENT_PREFIXES.iter().any(|p| internal.starts_with(p))
}

/// Authoritative datagen-execution-only JVM package/class boundaries (methods
/// taking these types can only run during `runData` when `GatherDataEvent` fires,
/// never on a dedicated gameplay server where `DatagenModLoader.isRunningDataGen() == false`).
pub fn is_datagen_only_internal_class(internal: &str) -> bool {
    // Pure Vanilla runtime enums/value types and server worldgen builders under
    // `net/minecraft/data/` remain normal server-classpath classes.
    if internal == "net/minecraft/data/recipes/RecipeCategory"
        || internal.starts_with("net/minecraft/data/worldgen/")
    {
        return false;
    }
    const DATAGEN_PREFIXES: &[&str] = &[
        "net/minecraft/data/",
        "net/neoforged/neoforge/data/event/",
        "net/neoforged/neoforge/common/data/",
        "net/neoforged/neoforge/client/model/generators/",
    ];
    if DATAGEN_PREFIXES.iter().any(|p| internal.starts_with(p)) {
        return true;
    }
    matches!(
        internal.split('$').next().unwrap_or(internal),
        "com/tterrag/registrate/providers/RegistrateProvider"
            | "com/tterrag/registrate/providers/RegistrateBlockstateProvider"
            | "com/tterrag/registrate/providers/RegistrateItemModelProvider"
            | "com/tterrag/registrate/providers/RegistrateRecipeProvider"
            | "com/tterrag/registrate/providers/RegistrateTagsProvider"
            | "com/tterrag/registrate/providers/RegistrateItemTagsProvider"
            | "com/tterrag/registrate/providers/RegistrateLangProvider"
            | "com/tterrag/registrate/providers/RegistrateAdvancementProvider"
            | "com/tterrag/registrate/providers/RegistrateLookupFillerProvider"
            | "com/tterrag/registrate/providers/RegistrateGenericProvider"
            | "com/tterrag/registrate/providers/loot/RegistrateLootTableProvider"
            | "com/tterrag/registrate/providers/loot/RegistrateBlockLootTables"
            | "com/tterrag/registrate/providers/loot/RegistrateEntityLootTables"
    )
}

/// `true` when `internal` is unreachable at gameplay dedicated-server runtime
/// (either `Dist.CLIENT`-only or datagen-only) and lowers to `Insn::ClientOnlyTrap`.
pub(super) fn is_client_or_datagen_trap_class(internal: &str) -> bool {
    is_client_only_internal_class(internal) || is_datagen_only_internal_class(internal)
}

/// Returns `true` if a JVM method descriptor mentions any authoritative
/// `Dist.CLIENT`-only or datagen-only class in its parameter or return types (JVMS §5.4.3).
pub fn descriptor_mentions_client_only(descriptor: &str) -> bool {
    let bytes = descriptor.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'L' {
            if let Some(rel_end) = descriptor[i + 1..].find(';') {
                let internal = &descriptor[i + 1..i + 1 + rel_end];
                if is_client_or_datagen_trap_class(internal) {
                    return true;
                }
                i += rel_end + 2;
                continue;
            }
        }
        i += 1;
    }
    false
}

/// Returns `true` if `internal` names a Fabric intermediary Minecraft class
/// (`net/minecraft/class_<digits>` or inner `$...` of one). On Mojang-mapped
/// NeoForge dedicated servers where intermediary classes do not exist on the
/// classpath, any reference throws `NoClassDefFoundError` (JVMS §5.3.5).
pub fn is_fabric_intermediary_class(internal: &str) -> bool {
    let Some(rest) = internal.strip_prefix("net/minecraft/class_") else {
        return false;
    };
    let digits = rest.split('$').next().unwrap_or("");
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Returns `true` if `internal` belongs to the JDK, Vanilla, Mojang, NeoForge,
/// Forge, or bundled Minecraft runtime libraries (never treated as an absent
/// optional third-party mod — missing symbols there remain real Tier-3 blockers).
pub(super) fn is_runtime_or_loader_core_namespace(internal: &str) -> bool {
    if is_forbidden_class(internal) {
        return true;
    }
    const CORE_PREFIXES: &[&str] = &[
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
    ];
    CORE_PREFIXES.iter().any(|p| internal.starts_with(p))
}

/// Returns `true` if a JVM method descriptor mentions any class that is provably
/// absent from the closed-world dedicated-server classpath (`VerifiedClassPool`).
pub(super) fn descriptor_mentions_absent_optional_dep(descriptor: &str, pool: &VerifiedClassPool) -> bool {
    let bytes = descriptor.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'L' {
            if let Some(rel_end) = descriptor[i + 1..].find(';') {
                let internal = &descriptor[i + 1..i + 1 + rel_end];
                if pool.is_absent_optional_dep_class(internal) {
                    return true;
                }
                i += rel_end + 2;
                continue;
            }
        }
        i += 1;
    }
    false
}

/// Returns `true` if a JVM method descriptor mentions any `Dist.CLIENT`-only or
/// datagen-only class, including pool classes annotated `@OnlyIn(Dist.CLIENT)` /
/// `@Environment(EnvType.CLIENT)` or extending a client/datagen class.
pub(super) fn descriptor_mentions_client_only_with_pool(
    descriptor: &str,
    pool: Option<&VerifiedClassPool>,
) -> bool {
    let Some(pool) = pool else {
        return descriptor_mentions_client_only(descriptor);
    };
    let bytes = descriptor.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'L' {
            if let Some(rel_end) = descriptor[i + 1..].find(';') {
                let internal = &descriptor[i + 1..i + 1 + rel_end];
                if pool.is_client_only_class(internal) {
                    return true;
                }
                i += rel_end + 2;
                continue;
            }
        }
        i += 1;
    }
    false
}

/// Returns `true` when a method carries an authoritative client-only stripping
/// annotation (`@OnlyIn(Dist.CLIENT)` or `@Environment(EnvType.CLIENT)`).
pub(super) fn method_has_client_only_annotation(
    annotations: &BTreeMap<String, BTreeMap<String, AnnotationValue>>,
) -> bool {
    for ann_name in [
        "net/neoforged/api/distmarker/OnlyIn",
        "net/minecraftforge/api/distmarker/OnlyIn",
        "net/fabricmc/api/Environment",
    ] {
        if let Some(pairs) = annotations.get(ann_name) {
            if matches!(
                pairs.get("value"),
                Some(AnnotationValue::Enum(_, val)) if val == "CLIENT"
            ) {
                return true;
            }
        }
    }
    false
}

/// Forbidden-prefix owners for which an explicit, method-level pure non-IO /
/// non-reflective subset is allowlisted inside [`PureJdkOp::resolve`]. Every
/// method outside that exact signature allowlist still fails closed with
/// [`VmError::ForbiddenHostClass`].
pub(super) fn is_safe_granular_forbidden_owner(class: &str) -> bool {
    is_pure_in_memory_io_class(class)
        || matches!(
            class,
            "java/lang/Class"
                | "java/lang/ClassLoader"
                | "java/lang/Package"
                | "java/lang/Runtime"
                | "java/lang/System"
                | "java/lang/Thread"
                | "java/lang/reflect/Array"
                | "java/lang/reflect/Modifier"
                | "java/lang/reflect/Type"
                | "java/nio/file/Path"
                | "java/nio/file/Paths"
                | "java/nio/ByteBuffer"
                | "java/nio/Buffer"
                | "java/nio/ByteOrder"
                | "java/nio/charset/Charset"
                | "java/nio/charset/StandardCharsets"
                | "java/net/URLDecoder"
                | "java/net/URLEncoder"
                | "org/objectweb/asm/Type"
        )
}

/// Pure in-memory `java/io/*` stream/writer/exception classes backed exclusively
/// by hook-local [`HookArena`] buffers (never touching host filesystem or OS IO;
/// capability-bearing OS handle classes like `File`, `Files`, `Path`, `FileInputStream`,
/// `FileOutputStream`, `Socket`, `URL`, `ProcessBuilder` remain 100% hard-forbidden).
pub(super) fn is_pure_in_memory_io_class(class: &str) -> bool {
    matches!(
        class,
        "java/io/ByteArrayOutputStream"
            | "java/io/ByteArrayInputStream"
            | "java/io/DataInputStream"
            | "java/io/DataOutputStream"
            | "java/io/StringWriter"
            | "java/io/StringReader"
            | "java/io/InputStream"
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
            | "java/io/PrintWriter"
            | "java/io/PrintStream"
            | "java/io/Closeable"
            | "java/io/Flushable"
            | "java/io/IOException"
            | "java/io/EOFException"
            | "java/io/UTFDataFormatException"
            | "java/io/UncheckedIOException"
            | "java/io/FileNotFoundException"
            | "java/io/UnsupportedEncodingException"
            | "java/io/InterruptedIOException"
            | "java/io/CharConversionException"
            | "java/io/SyncFailedException"
            | "java/nio/charset/CharsetDecoder"
            | "java/nio/charset/CharsetEncoder"
            | "java/nio/charset/CodingErrorAction"
            | "java/nio/charset/CharacterCodingException"
            | "java/nio/charset/MalformedInputException"
            | "java/nio/charset/UnmappableCharacterException"
            | "java/nio/channels/ClosedChannelException"
            | "java/nio/channels/ClosedByInterruptException"
            | "java/nio/channels/AsynchronousCloseException"
            | "java/net/URI"
            | "java/net/URISyntaxException"
            | "java/net/MalformedURLException"
            | "java/net/SocketTimeoutException"
            | "java/net/SocketException"
            | "java/net/ConnectException"
            | "java/net/UnknownHostException"
            | "java/sql/SQLException"
            | "java/sql/SQLFeatureNotSupportedException"
            | "java/lang/reflect/InvocationTargetException"
            | "java/lang/reflect/UndeclaredThrowableException"
    )
}

/// `true` when `base` is an allowed target of `checkcast` / `instanceof` /
/// `anewarray` / `multianewarray` despite falling under a forbidden prefix
/// (specifically non-reflective `java/lang/Class` tokens and capability-free
/// in-memory stream/exception types).
pub(super) fn is_safe_type_check_target(base: &str) -> bool {
    matches!(
        base,
        "java/lang/Class"
            | "java/lang/ClassLoader"
            | "java/lang/Package"
            | "java/lang/reflect/Type"
            | "java/nio/file/Path"
            | "java/nio/ByteBuffer"
            | "java/nio/Buffer"
            | "java/nio/ByteOrder"
            | "java/nio/charset/Charset"
            | "java/net/URI"
            | "java/net/URISyntaxException"
            | "org/objectweb/asm/Type"
    ) || is_pure_in_memory_io_class(base)
}

// ---------------------------------------------------------------------------
