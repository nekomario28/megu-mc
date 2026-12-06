// SPDX-License-Identifier: LGPL-3.0-or-later

//! Clean-room Mixin-to-Event static lifter.
//!
//! Most real modpack Mixin usage is a small set of boring, standard
//! `@Inject(at = @At("HEAD" | "TAIL" | "RETURN"))` hooks on vanilla lifecycle
//! methods — damage, block break/place, server/player ticks, chat, join/leave,
//! and block interaction. [`lift_mixin_sites`] maps exactly those sites onto
//! megu's [`StandardEventHook`]s so
//! [`crate::fallback::classify_mod_with_mixins`] can promote a mod whose *only*
//! unsupported surface is a fully liftable mixin set from Tier 3
//! (`RequiresFallback`) to Tier 2 (`BoundedJvmShim`) with exact event
//! bindings.
//!
//! The lifter is strictly fail-closed. Anything it cannot prove safe —
//! `@Overwrite` / `@Redirect` / `@ModifyVariable` / `@ModifyArg` /
//! `@ModifyConstant` / unknown annotations,
//! `locals` capture, an `@At("INVOKE")`/`@At("FIELD")` target outside the
//! allowlisted [`INVOKE_POINT_RULES`]/[`FIELD_POINT_RULES`] tables, any
//! other non-trivial injection point, a cancellable injection at a point
//! where the vanilla work is already done, and any target class or method
//! outside the standard table — is reported [`UnliftableReason`] and keeps
//! the whole mod at Tier 3. It never guesses.
//!
//! Two additional real-world surfaces lift through narrow, verified paths:
//! MixinExtras `@ModifyReturnValue` (a post-phase return-value override on a
//! target whose vanilla method returns a value —
//! [`UnliftableReason::ReturnValueRequired`] on a `void` target), and the
//! allowlisted `@At("INVOKE")`/`@At("FIELD")` points, which bind the exact
//! lifecycle hook their call site identifies through
//! [`DynamicHookPoint`]. [`extract_entity_ai_spec`] reads an entity
//! subclass's `registerGoals`/`createAttributes` bytecode into a
//! declarative AI spec without a JVM. The non-mutating `@Shadow`/`@Unique`
//! member *declarations* are not injection sites at all and never reach the
//! lifter (see [`MixinMemberKind`]); a manually constructed site carrying
//! one still fails closed here.
//!
//! Two narrowly verified surfaces lift alongside `@Inject` sites instead of
//! blocking: read-only `@Accessor` getters (`get*`/`is*` shape on a
//! allowlisted plain stored vanilla field — [`lift_accessor_sites`]) and
//! read-only `@Invoker` calls (a verified pure query method —
//! [`lift_invoker_sites`]). Mutating accessors (`set*`), constructor or
//! mutating invokers (`<init>`, `spawnItemParticles`, `set*`), and any
//! member outside those tables stay strictly fail-closed. A
//! `cancellable = true` `TAIL`/`RETURN` site on a verified
//! value-returning target lifts as [`LiftedHookKind::ReturnValueOverride`]
//! (`CIR.setReturnValue`); on a void target it still fails closed as
//! `NonCancellablePostHook`. Finally, `net/minecraft/util/datafix/*`
//! targets execute only inside pre-1.21.1 save upgrades and
//! `net/minecraft/gametest/*` targets only inside the GameTest harness —
//! never live gameplay — so [`classify_mixin_target`] records them
//! `legacy_datafix_skipped` / `gametest_skipped` instead of letting them
//! veto a mod's live-gameplay surface, and a dedicated-server scan
//! records strictly client-visual-only targets (armor-trim sprite
//! paths, item eat/drink particles) as `client_cosmetic_skipped`.
//!
//! The target table below covers the 1.21.1 vanilla lifecycle in three naming
//! dialects, normalized by [`lift_mixin_sites`]:
//!
//! - Mojang official names in dot (`net.minecraft.world.entity.LivingEntity`)
//!   or slash (`net/minecraft/world/entity/LivingEntity`) form, per the
//!   official 1.21.1 `server.txt`/`client.txt` mappings (`hurt`, `tick`,
//!   `destroyBlock`, `place`/`placeBlock`, `handleChat`, `placeNewPlayer`,
//!   `remove`, `useWithoutItem`, `useItemOn`, `doTick`).
//! - Fabric Intermediary names (`net/minecraft/class_1309` + `method_5643`),
//!   per the `intermediary-1.21.1` / `yarn-1.21.1+build.3` mappings pinned by
//!   `tools/vanilla_data/gen_vanilla_data.sh`. Intermediary numbers are
//!   hierarchy-shared: an override inherits the parent's number (so
//!   `Entity`/`LivingEntity`/`Player`/`ServerPlayer` `tick()` all resolve to
//!   `method_5773`, `hurt` to `method_5643`), which is why broad targets like
//!   `Entity.tick` deliberately do *not* map to the player-scoped hooks.
//! - Yarn named aliases (`damage`, `tryBreakBlock`, `onPlayerConnect`,
//!   `onChatMessage`, `onUse`, `onUseWithItem`, `playerTick`) where they were
//!   verified in the same pinned mappings.
//!
//! Clean-room note: the table below is factual mapping data (class and method
//! names) only — no code, comments, or logic from Minecraft, Fabric, Yarn,
//! Intermediary, or any mod is copied, linked, bundled, or derived from here.

use std::fmt;

use crate::intermediary_map::TinyV2MappingTable;

/// The Mixin annotation attached to one injection site, as reported by the
/// caller's bytecode/config scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MixinAnnotationKind {
    Inject,
    Overwrite,
    Redirect,
    ModifyVariable,
    ModifyArg,
    ModifyConstant,
    /// MixinExtras `@ModifyReturnValue` — a post-phase transformation of
    /// the vanilla method's return value.
    ModifyReturnValue,
    Accessor,
    Invoker,
    /// `@Shadow` — declares a reference to an existing vanilla member.
    Shadow,
    /// `@Unique` — marks a mixin-private helper member.
    Unique,
    Unknown(String),
}

/// Whether one mixin member annotation injects/overwrites vanilla behavior
/// or merely *declares* a member. `@Shadow` only references an existing
/// vanilla field/method and `@Unique` only marks a mixin-private helper —
/// neither injects into, wraps, redirects, nor overwrites vanilla code, so
/// neither is an injection site (and neither is a Tier-3 blocker).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MixinMemberKind {
    /// An injection/transformation the lifter must judge fail-closed.
    Injection,
    /// A non-mutating declaration (`@Shadow`, `@Unique`) — recorded in
    /// scan diagnostics, never lifted and never a blocker.
    Declaration,
}

impl MixinAnnotationKind {
    /// Stable operator-facing name (`@Inject`, `@Redirect`, ...).
    pub fn as_str(&self) -> &str {
        match self {
            Self::Inject => "@Inject",
            Self::Overwrite => "@Overwrite",
            Self::Redirect => "@Redirect",
            Self::ModifyVariable => "@ModifyVariable",
            Self::ModifyArg => "@ModifyArg",
            Self::ModifyConstant => "@ModifyConstant",
            Self::ModifyReturnValue => "@ModifyReturnValue",
            Self::Accessor => "@Accessor",
            Self::Invoker => "@Invoker",
            Self::Shadow => "@Shadow",
            Self::Unique => "@Unique",
            Self::Unknown(name) => name.as_str(),
        }
    }

    /// [`MixinMemberKind::Declaration`] for `@Shadow`/`@Unique`;
    /// [`MixinMemberKind::Injection`] for everything else.
    pub fn member_kind(&self) -> MixinMemberKind {
        match self {
            Self::Shadow | Self::Unique => MixinMemberKind::Declaration,
            _ => MixinMemberKind::Injection,
        }
    }
}

impl fmt::Display for MixinAnnotationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Classify one annotation descriptor (JVMS constant-pool form, dotted
/// form, or a bare `@Name`) into the mixin annotation it names.
///
/// Returns `None` for annotations outside the Mixin/MixinExtras families,
/// so a caller scanning a class never mistakes a random annotation for an
/// injection. Anything inside those families that this lifter does not
/// know stays [`MixinAnnotationKind::Unknown`] — fail closed, never
/// guessed into a supported kind.
pub fn mixin_annotation_kind_from_descriptor(descriptor: &str) -> Option<MixinAnnotationKind> {
    let mut name = descriptor.trim();
    if let Some(inner) = name
        .strip_prefix('L')
        .and_then(|rest| rest.strip_suffix(';'))
    {
        name = inner;
    }
    if let Some(stripped) = name.strip_prefix('@') {
        name = stripped;
    }
    let dotted = name.replace('.', "/");
    // MixinExtras (com.llamalad7.mixinextras.injector.*).
    if dotted.starts_with("com/llamalad7/mixinextras/") {
        let simple = dotted.rsplit('/').next().unwrap_or(dotted.as_str());
        return Some(match simple {
            "ModifyReturnValue" => MixinAnnotationKind::ModifyReturnValue,
            "ModifyExpressionValue"
            | "ModifyReceiver"
            | "ModifyArgs"
            | "WrapOperation"
            | "WrapWithCondition"
            | "Local"
            | "Share" => MixinAnnotationKind::Unknown(format!("@ModifyReturnValue-family:{simple}")),
            other => MixinAnnotationKind::Unknown(format!("@com/llamalad7/mixinextras:{other}")),
        });
    }
    if !dotted.contains("spongepowered/asm/mixin") && !dotted.contains("ModifyReturnValue") {
        return None;
    }
    let simple = dotted.rsplit('/').next().unwrap_or(dotted.as_str());
    Some(match simple {
        "Inject" => MixinAnnotationKind::Inject,
        "Overwrite" => MixinAnnotationKind::Overwrite,
        "Redirect" => MixinAnnotationKind::Redirect,
        "ModifyVariable" => MixinAnnotationKind::ModifyVariable,
        "ModifyArg" => MixinAnnotationKind::ModifyArg,
        "ModifyConstant" => MixinAnnotationKind::ModifyConstant,
        "ModifyReturnValue" => MixinAnnotationKind::ModifyReturnValue,
        "Accessor" => MixinAnnotationKind::Accessor,
        "Invoker" => MixinAnnotationKind::Invoker,
        "Shadow" => MixinAnnotationKind::Shadow,
        "Unique" => MixinAnnotationKind::Unique,
        other => MixinAnnotationKind::Unknown(format!("@{other}")),
    })
}

/// The `@At` injection point of one site. `None`/`Other` capture anything the
/// scan could not reduce to a known point; both fail closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InjectPoint {
    Head,
    Tail,
    Return,
    Invoke(String),
    Field(String),
    Other(String),
}

impl InjectPoint {
    /// Stable operator-facing name (`HEAD`, `INVOKE`, ...).
    pub fn as_str(&self) -> &str {
        match self {
            Self::Head => "HEAD",
            Self::Tail => "TAIL",
            Self::Return => "RETURN",
            Self::Invoke(detail) | Self::Field(detail) | Self::Other(detail) => detail.as_str(),
        }
    }
}

impl fmt::Display for InjectPoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invoke(detail) => write!(f, "INVOKE({detail})"),
            Self::Field(detail) => write!(f, "FIELD({detail})"),
            other => f.write_str(other.as_str()),
        }
    }
}

/// One Mixin injection site extracted from a mod JAR (bytecode scan or mixin
/// config), already reduced to the fields the lifter needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixinSite {
    /// Internal name of the mixin class declaring the handler.
    pub mixin_class: String,
    /// Vanilla class the handler injects into; dot, slash, descriptor, or
    /// Intermediary form are all accepted and normalized by the lifter.
    pub target_class: String,
    /// Target method name in the same dialect as `target_class`.
    pub target_method: String,
    pub annotation: MixinAnnotationKind,
    /// `@At` point. `None` means the scan saw no usable `at=` and fails closed.
    pub at: Option<InjectPoint>,
    /// `cancellable = true` on the `@Inject`.
    pub cancellable: bool,
    /// Handler captures locals (`locals = ...` or `LocalCapture`).
    pub captures_locals: bool,
    /// Declared name of the mixin handler method itself (e.g. `getYRot`) —
    /// the name an `@Accessor`'s shape is judged by.
    pub handler_name: String,
    /// JVM descriptor of the handler method (`()F` for a read-only getter,
    /// `(F)V` for a mutating setter). Empty when the producer does not know
    /// it; the accessor lifter treats that as unverifiable.
    pub handler_descriptor: String,
}

/// The standard lifecycle events a lifted site binds to in the Tier 2
/// (`BoundedJvmShim`) JVM shim runtime. `*Pre` hooks fire before the vanilla
/// body (cancellable); `*Post` hooks fire after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum StandardEventHook {
    EntityDamagePre,
    EntityDamagePost,
    BlockBreakPre,
    BlockBreakPost,
    BlockPlacePre,
    BlockPlacePost,
    ServerTickPre,
    ServerTickPost,
    PlayerTickPre,
    PlayerTickPost,
    ServerChat,
    PlayerJoin,
    PlayerLeave,
    BlockInteract,
    /// An entity used a held item in the air (NeoForge
    /// `RightClickItem`, Fabric `UseItemCallback`).
    ItemUse,
    /// A player attack on an entity, before damage resolves (Fabric
    /// `AttackEntityCallback`).
    EntityAttack,
    /// A living entity died (NeoForge `LivingDeathEvent`).
    EntityDeath,
    /// An entity was added to a level (NeoForge `EntityJoinLevelEvent`).
    EntityJoinLevel,
    /// The server command dispatcher is being built (NeoForge
    /// `RegisterCommandsEvent`, Fabric `CommandRegistrationCallback`).
    CommandRegister,
    /// A farmland block was trampled into dirt (`FarmBlock.turnToDirt`).
    FarmlandTrample,
    /// A player's ability to eat was queried (`Player.canEat`).
    PlayerCanEatQuery,
    /// An item was used on a block (`Item.useOn`, Fabric `useOnBlock`).
    ItemUseOnBlock,
    /// Any entity ticked (`Entity.tick` — every entity, not just players).
    EntityTick,
    /// An entity's persistent data was loaded or saved
    /// (`Entity.load` / `Entity.save`).
    EntityDataSync,
    /// A fence block's connection query ran (`FenceBlock.connectsTo` /
    /// `FenceBlock.isSameFence`).
    BlockConnectQuery,
    /// A campfire's smoke-source query ran (`CampfireBlock.isSmokeSource`).
    CampfireSmokeQuery,
    /// A crop/stem block's soil-suitability query ran
    /// (`CropBlock.mayPlaceOn` / `StemBlock.mayPlaceOn`).
    PlantPlaceQuery,
    /// A flowing fluid's pass-through query ran
    /// (`FlowingFluid.canPassThrough`).
    FluidPassQuery,
    /// A scoreboard team membership changed
    /// (`ServerScoreboard.addPlayerToTeam` / `removePlayerFromTeam`).
    ScoreboardTeamChange,
    /// Server datapack resources reloaded
    /// (`MinecraftServer.reloadResources` /
    /// `ReloadableServerResources.loadResources`).
    ResourceReload,
    /// Map data was loaded, saved, or banner-checked
    /// (`MapItemSavedData.load` / `save` / `checkBanners`).
    MapDataSync,
    /// A tree/soil suitability query ran (`Feature.isGrassOrDirt` /
    /// `TrunkPlacer.setDirtAt`).
    TreeSoilQuery,
    /// A loot bonus-count function rolled
    /// (`EnchantedCountIncreaseFunction.run`).
    LootBonusRoll,
    /// A structure pool element placed into the world
    /// (`SinglePoolElement.place`).
    StructurePiecePlace,
    /// The vanilla damage amount is being applied — `LivingEntity.hurt`
    /// reached its `actuallyHurt`/`applyArmorCalculations` call. Distinct
    /// from [`Self::EntityDamagePre`], which fires before the hurt body
    /// runs: a `@At("INVOKE")` site there observes the *post-modifier*
    /// amount on its way into the health subtraction.
    EntityDamageApply,
    /// A player's food/regeneration tick ran inside `Player.tick`
    /// (`FoodData.tick`).
    PlayerFoodTick,
    /// A block entity ticked inside the level's
    /// `tickBlockEntities` loop (`TickingBlockEntity.tick`).
    BlockEntityTick,
    /// An entity registered its AI goals (`Mob.registerGoals`), i.e. the
    /// `TAIL`/`RETURN` point of the goal table construction.
    EntityGoalsRegister,
}

impl StandardEventHook {
    /// Stable operator-facing name (the variant name).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::EntityDamagePre => "EntityDamagePre",
            Self::EntityDamagePost => "EntityDamagePost",
            Self::BlockBreakPre => "BlockBreakPre",
            Self::BlockBreakPost => "BlockBreakPost",
            Self::BlockPlacePre => "BlockPlacePre",
            Self::BlockPlacePost => "BlockPlacePost",
            Self::ServerTickPre => "ServerTickPre",
            Self::ServerTickPost => "ServerTickPost",
            Self::PlayerTickPre => "PlayerTickPre",
            Self::PlayerTickPost => "PlayerTickPost",
            Self::ServerChat => "ServerChat",
            Self::PlayerJoin => "PlayerJoin",
            Self::PlayerLeave => "PlayerLeave",
            Self::BlockInteract => "BlockInteract",
            Self::ItemUse => "ItemUse",
            Self::EntityAttack => "EntityAttack",
            Self::EntityDeath => "EntityDeath",
            Self::EntityJoinLevel => "EntityJoinLevel",
            Self::CommandRegister => "CommandRegister",
            Self::FarmlandTrample => "FarmlandTrample",
            Self::PlayerCanEatQuery => "PlayerCanEatQuery",
            Self::ItemUseOnBlock => "ItemUseOnBlock",
            Self::EntityTick => "EntityTick",
            Self::EntityDataSync => "EntityDataSync",
            Self::BlockConnectQuery => "BlockConnectQuery",
            Self::CampfireSmokeQuery => "CampfireSmokeQuery",
            Self::PlantPlaceQuery => "PlantPlaceQuery",
            Self::FluidPassQuery => "FluidPassQuery",
            Self::ScoreboardTeamChange => "ScoreboardTeamChange",
            Self::ResourceReload => "ResourceReload",
            Self::MapDataSync => "MapDataSync",
            Self::TreeSoilQuery => "TreeSoilQuery",
            Self::LootBonusRoll => "LootBonusRoll",
            Self::StructurePiecePlace => "StructurePiecePlace",
            Self::EntityDamageApply => "EntityDamageApply",
            Self::PlayerFoodTick => "PlayerFoodTick",
            Self::BlockEntityTick => "BlockEntityTick",
            Self::EntityGoalsRegister => "EntityGoalsRegister",
        }
    }
}

impl fmt::Display for StandardEventHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How a lifted binding relates to the vanilla method's return value.
/// Plain observation sites are [`LiftedHookKind::Standard`]; a
/// `cancellable = true` `TAIL`/`RETURN` site on a verified
/// value-returning target is [`LiftedHookKind::ReturnValueOverride`],
/// where `CallbackInfoReturnable.setReturnValue` lowers onto a
/// return-value override — distinct from the fail-closed
/// [`UnliftableReason::NonCancellablePostHook`] rejection a post hook on
/// a void target still gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiftedHookKind {
    /// A plain pre/post observation binding.
    Standard,
    /// A post-phase return-value override (`CIR.setReturnValue`).
    ReturnValueOverride,
}

impl LiftedHookKind {
    /// Stable operator-facing name.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::ReturnValueOverride => "ReturnValueOverride",
        }
    }
}

impl fmt::Display for LiftedHookKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One successfully lifted injection site bound to a standard event hook.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiftedBinding {
    pub site: MixinSite,
    pub hook: StandardEventHook,
    /// Mirrors the site's `cancellable` flag; `false` for non-cancellable
    /// post hooks and `true` for post hooks only when the verified target
    /// returns a value ([`LiftedHookKind::ReturnValueOverride`] — a
    /// cancellable post injection on a void target is
    /// [`UnliftableReason::NonCancellablePostHook`]).
    pub cancellable: bool,
    /// Whether the binding observes or overrides the vanilla return
    /// value. [`LiftedHookKind::ReturnValueOverride`] only on
    /// `cancellable` `TAIL`/`RETURN` sites against verified
    /// value-returning targets.
    pub kind: LiftedHookKind,
}

/// Why a single site cannot lift. Every variant keeps the mod at Tier 3.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnliftableReason {
    /// Anything other than plain `@Inject` (`@Overwrite`, `@Redirect`,
    /// `@ModifyVariable`, `@ModifyArg`, `@ModifyConstant`, `@Accessor`,
    /// `@Invoker`, or an unrecognized annotation).
    UnsupportedAnnotation,
    /// Injection point outside `HEAD`/`TAIL`/`RETURN`, or no usable `at=`.
    UnsupportedInjectPoint,
    /// Handler captures local variables (`locals`/`LocalCapture`) — the shim
    /// event API cannot reproduce captured locals.
    CapturesLocals,
    /// Target class or method outside the verified standard-hook table
    /// (e.g. deep chunk/physics internals such as Valkyrien Skies 2 Mixins).
    UnknownTarget,
    /// `cancellable = true` at `TAIL`/`RETURN` (or any post-event binding):
    /// the vanilla work already happened, so the hook cannot be cancelled.
    NonCancellablePostHook,
    /// `@ModifyReturnValue` on a target whose vanilla method returns
    /// nothing — there is no return value to transform, so the site stays
    /// unliftable rather than becoming a no-op.
    ReturnValueRequired,
}

impl UnliftableReason {
    /// Stable operator-facing name (the variant name).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::UnsupportedAnnotation => "UnsupportedAnnotation",
            Self::UnsupportedInjectPoint => "UnsupportedInjectPoint",
            Self::CapturesLocals => "CapturesLocals",
            Self::UnknownTarget => "UnknownTarget",
            Self::NonCancellablePostHook => "NonCancellablePostHook",
            Self::ReturnValueRequired => "ReturnValueRequired",
        }
    }
}

impl fmt::Display for UnliftableReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Verdict for one mod's complete Mixin surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MixinLiftVerdict {
    /// Every site lifted; `[]` only when the caller passed an empty slice.
    FullyLiftable(Vec<LiftedBinding>),
    /// At least one site failed closed; the mod stays Tier 3. `lifted`
    /// records the bindings that *would* have applied for diagnostics.
    RequiresFallback {
        lifted: Vec<LiftedBinding>,
        unliftable: Vec<(MixinSite, UnliftableReason)>,
    },
}

/// One row of the standard-hook target table: a vanilla lifecycle method,
/// named in every accepted dialect, bound to a `HEAD` (pre) hook and a
/// `TAIL`/`RETURN` (post) hook. Single-phase events repeat the same hook.
struct StandardTarget {
    /// Accepted `target_class` values after [`normalize_class`] (`a/b/C` form).
    classes: &'static [&'static str],
    /// Accepted `target_method` values (Mojang, Intermediary, Yarn named).
    methods: &'static [&'static str],
    /// Hook bound for `@At("HEAD")`.
    pre: StandardEventHook,
    /// Hook bound for `@At("TAIL")` / `@At("RETURN")`.
    post: StandardEventHook,
}

/// The verified 1.21.1 vanilla lifecycle table. Method aliases per class were
/// cross-checked against the pinned Intermediary/Yarn mappings and Mojang
/// `server.txt`/`client.txt`; see the module docs for the exact pairs.
const STANDARD_TARGETS: &[StandardTarget] = &[
    // Entity damage: `Entity.hurt`/`LivingEntity.hurt` (intermediary
    // `Entity.damage` = class_1297.method_5643, inherited by LivingEntity).
    // `Player.hurt`/`ServerPlayer.hurt` intentionally stay unmapped: the
    // shim cannot narrow dispatch to one entity subclass.
    StandardTarget {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/world/entity/LivingEntity",
            "net/minecraft/class_1297",
            "net/minecraft/class_1309",
        ],
        methods: &["hurt", "damage", "method_5643"],
        pre: StandardEventHook::EntityDamagePre,
        post: StandardEventHook::EntityDamagePost,
    },
    // Block break: `ServerPlayerGameMode.destroyBlock` (intermediary
    // `tryBreakBlock` = class_3225.method_14266).
    StandardTarget {
        classes: &[
            "net/minecraft/server/level/ServerPlayerGameMode",
            "net/minecraft/class_3225",
        ],
        methods: &["destroyBlock", "tryBreakBlock", "method_14266"],
        pre: StandardEventHook::BlockBreakPre,
        post: StandardEventHook::BlockBreakPost,
    },
    // Block place: `BlockItem.place` / `BlockItem.placeBlock` (intermediary
    // `place` = class_1747.method_7712, `method_7708`).
    StandardTarget {
        classes: &[
            "net/minecraft/world/item/BlockItem",
            "net/minecraft/class_1747",
        ],
        methods: &["place", "placeBlock", "method_7712", "method_7708"],
        pre: StandardEventHook::BlockPlacePre,
        post: StandardEventHook::BlockPlacePost,
    },
    // Server level tick: `ServerLevel.tick` (class_3218.method_18765).
    StandardTarget {
        classes: &[
            "net/minecraft/server/level/ServerLevel",
            "net/minecraft/class_3218",
        ],
        methods: &["tick", "method_18765"],
        pre: StandardEventHook::ServerTickPre,
        post: StandardEventHook::ServerTickPost,
    },
    // Player tick: `Player.tick` and `ServerPlayer.tick`/`doTick`
    // (class_1657/class_3222.method_5773 via Entity.tick inheritance,
    // class_3222.method_14226 = yarn `playerTick` = Mojang `doTick`).
    // `Entity.tick`/`LivingEntity.tick` stay unmapped: they tick far more
    // than players, so lifting them would silently change semantics.
    StandardTarget {
        classes: &[
            "net/minecraft/world/entity/player/Player",
            "net/minecraft/server/level/ServerPlayer",
            "net/minecraft/class_1657",
            "net/minecraft/class_3222",
        ],
        methods: &[
            "tick",
            "doTick",
            "playerTick",
            "method_5773",
            "method_14226",
        ],
        pre: StandardEventHook::PlayerTickPre,
        post: StandardEventHook::PlayerTickPost,
    },
    // Server chat: `ServerGamePacketListenerImpl.handleChat` and its
    // `ServerGamePacketListener` interface declaration (intermediary
    // `onChatMessage` = method_12048 on class_3244 / class_2792).
    StandardTarget {
        classes: &[
            "net/minecraft/server/network/ServerGamePacketListenerImpl",
            "net/minecraft/network/protocol/game/ServerGamePacketListener",
            "net/minecraft/class_3244",
            "net/minecraft/class_2792",
        ],
        methods: &["handleChat", "onChatMessage", "method_12048"],
        pre: StandardEventHook::ServerChat,
        post: StandardEventHook::ServerChat,
    },
    // Player join: `PlayerList.placeNewPlayer` (intermediary
    // `onPlayerConnect` = class_3324.method_14570).
    StandardTarget {
        classes: &[
            "net/minecraft/server/players/PlayerList",
            "net/minecraft/class_3324",
        ],
        methods: &["placeNewPlayer", "onPlayerConnect", "method_14570"],
        pre: StandardEventHook::PlayerJoin,
        post: StandardEventHook::PlayerJoin,
    },
    // Player leave: `PlayerList.remove` (class_3324.method_14611).
    StandardTarget {
        classes: &[
            "net/minecraft/server/players/PlayerList",
            "net/minecraft/class_3324",
        ],
        methods: &["remove", "method_14611"],
        pre: StandardEventHook::PlayerLeave,
        post: StandardEventHook::PlayerLeave,
    },
    // Block interact: `BlockBehaviour.useWithoutItem`/`useItemOn` plus the
    // `BlockBehaviour$BlockStateBase` wrappers (class_4970.method_55766/
    // method_55765, class_4970$class_4971.method_55781/method_55780; yarn
    // `onUse`/`onUseWithItem`). Legacy `use`/`onUse` names are accepted on
    // the same classes for pre-split mappings.
    StandardTarget {
        classes: &[
            "net/minecraft/world/level/block/state/BlockBehaviour",
            "net/minecraft/world/level/block/state/BlockBehaviour$BlockStateBase",
            "net/minecraft/class_4970",
            "net/minecraft/class_4970$class_4971",
        ],
        methods: &[
            "useWithoutItem",
            "useItemOn",
            "use",
            "onUse",
            "onUseWithItem",
            "method_55766",
            "method_55765",
            "method_55781",
            "method_55780",
        ],
        pre: StandardEventHook::BlockInteract,
        post: StandardEventHook::BlockInteract,
    },
    // -------------------------------------------------------------------
    // Universal 1.21.1 single-phase hooks: generic vanilla gameplay query
    // and lifecycle methods every loader ecosystem mixins into. Like
    // `ServerChat`, `HEAD` and `TAIL`/`RETURN` bind the same hook — the
    // event describes the call, and only a `HEAD` site may cancel it.
    // -------------------------------------------------------------------
    // Farmland trample: `FarmBlock.turnToDirt` (yarn `setToDirt` =
    // class_2344.method_10125). `fallOn` deliberately stays unmapped: it
    // covers every fall onto farmland, not just the trample decision.
    StandardTarget {
        classes: &[
            "net/minecraft/world/level/block/FarmBlock",
            "net/minecraft/class_2344",
        ],
        methods: &[
            "turnToDirt",
            "setToDirt",
            "method_10125",
            "turnToDirt(Lnet/minecraft/world/entity/Entity;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;)V",
        ],
        pre: StandardEventHook::FarmlandTrample,
        post: StandardEventHook::FarmlandTrample,
    },
    // Eat check: `Player.canEat` (yarn `canConsume` = method_7332).
    StandardTarget {
        classes: &[
            "net/minecraft/world/entity/player/Player",
            "net/minecraft/class_1657",
        ],
        methods: &["canEat", "canConsume", "method_7332", "canEat(Z)Z"],
        pre: StandardEventHook::PlayerCanEatQuery,
        post: StandardEventHook::PlayerCanEatQuery,
    },
    // Item used on a block: `Item.useOn` (yarn `useOnBlock` =
    // method_7884). Distinct from `BlockInteract` (`Block.useItemOn`): this
    // is the item-side entry point every item inherits.
    StandardTarget {
        classes: &["net/minecraft/world/item/Item", "net/minecraft/class_1792"],
        methods: &[
            "useOn",
            "useOnBlock",
            "method_7884",
            "useOn(Lnet/minecraft/world/item/context/UseOnContext;)Lnet/minecraft/world/InteractionResult;",
        ],
        pre: StandardEventHook::ItemUseOnBlock,
        post: StandardEventHook::ItemUseOnBlock,
    },
    // Entity tick: `Entity.tick` (class_1297.method_5773). This is the
    // whole-entity tick — `LivingEntity.tick` stays unmapped (it runs for
    // a materially different population than the shim can narrow), while
    // `Player`/`ServerPlayer` `tick` keeps binding `PlayerTick*` from the
    // row above.
    StandardTarget {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["tick", "method_5773", "tick()V"],
        pre: StandardEventHook::EntityTick,
        post: StandardEventHook::EntityTick,
    },
    // Entity persistence: `Entity.load` / `Entity.save` (yarn `readNbt` /
    // `writeNbt` = method_5651 / method_5647).
    StandardTarget {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &[
            "load",
            "save",
            "readNbt",
            "writeNbt",
            "method_5651",
            "method_5647",
            "load(Lnet/minecraft/nbt/CompoundTag;)V",
            "save(Lnet/minecraft/nbt/CompoundTag;)Z",
        ],
        pre: StandardEventHook::EntityDataSync,
        post: StandardEventHook::EntityDataSync,
    },
    // Fence connection query: `FenceBlock.connectsTo` / `isSameFence`
    // (yarn `canConnect` / `canConnectToFence` = method_10184 /
    // method_26375).
    StandardTarget {
        classes: &[
            "net/minecraft/world/level/block/FenceBlock",
            "net/minecraft/class_2354",
        ],
        methods: &[
            "connectsTo",
            "isSameFence",
            "canConnect",
            "canConnectToFence",
            "method_10184",
            "method_26375",
            "connectsTo(Lnet/minecraft/world/level/block/state/BlockState;ZLnet/minecraft/core/Direction;)Z",
        ],
        pre: StandardEventHook::BlockConnectQuery,
        post: StandardEventHook::BlockConnectQuery,
    },
    // Campfire smoke query: `CampfireBlock.isSmokeSource` (yarn
    // `isLitCampfire` = method_23896 — the hay-bale smoke-height check).
    StandardTarget {
        classes: &[
            "net/minecraft/world/level/block/CampfireBlock",
            "net/minecraft/class_3922",
        ],
        methods: &[
            "isSmokeSource",
            "isLitCampfire",
            "method_23896",
            "isSmokeSource(Lnet/minecraft/world/level/block/state/BlockState;)Z",
        ],
        pre: StandardEventHook::CampfireSmokeQuery,
        post: StandardEventHook::CampfireSmokeQuery,
    },
    // Plant soil query: `CropBlock.mayPlaceOn` / `StemBlock.mayPlaceOn`
    // (yarn `canPlantOnTop` = method_9695, declared on the shared
    // BushBlock/PlantBlock parent so both overrides share the number).
    StandardTarget {
        classes: &[
            "net/minecraft/world/level/block/CropBlock",
            "net/minecraft/world/level/block/StemBlock",
            "net/minecraft/class_2302",
            "net/minecraft/class_2513",
        ],
        methods: &[
            "mayPlaceOn",
            "canPlantOnTop",
            "method_9695",
            "mayPlaceOn(Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/BlockGetter;Lnet/minecraft/core/BlockPos;)Z",
        ],
        pre: StandardEventHook::PlantPlaceQuery,
        post: StandardEventHook::PlantPlaceQuery,
    },
    // Fluid spread query: `FlowingFluid.canPassThrough` (yarn
    // `canFlowThrough` = method_15746).
    StandardTarget {
        classes: &[
            "net/minecraft/world/level/material/FlowingFluid",
            "net/minecraft/class_3609",
        ],
        methods: &[
            "canPassThrough",
            "canFlowThrough",
            "method_15746",
            "canPassThrough(Lnet/minecraft/world/level/BlockGetter;Lnet/minecraft/world/level/material/Fluid;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/core/Direction;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/material/FluidState;)Z",
        ],
        pre: StandardEventHook::FluidPassQuery,
        post: StandardEventHook::FluidPassQuery,
    },
    // Scoreboard team change: `ServerScoreboard.addPlayerToTeam` /
    // `removePlayerFromTeam` (inherited from `Scoreboard`; yarn
    // `addScoreHolderToTeam` / `removeScoreHolderFromTeam` =
    // method_1172 / method_1157).
    StandardTarget {
        classes: &[
            "net/minecraft/server/ServerScoreboard",
            "net/minecraft/class_2995",
        ],
        methods: &[
            "addPlayerToTeam",
            "removePlayerFromTeam",
            "addScoreHolderToTeam",
            "removeScoreHolderFromTeam",
            "method_1172",
            "method_1157",
            "addPlayerToTeam(Ljava/lang/String;Lnet/minecraft/world/scores/PlayerTeam;)V",
            "removePlayerFromTeam(Ljava/lang/String;Lnet/minecraft/world/scores/PlayerTeam;)V",
        ],
        pre: StandardEventHook::ScoreboardTeamChange,
        post: StandardEventHook::ScoreboardTeamChange,
    },
    // Resource reload: `MinecraftServer.reloadResources` (method_29439;
    // `MinecraftServer` keeps its own name under intermediary) and
    // `ReloadableServerResources.loadResources` (yarn `DataPackContents`
    // `reload` = class_5350.method_29466).
    StandardTarget {
        classes: &[
            "net/minecraft/server/MinecraftServer",
            "net/minecraft/server/ReloadableServerResources",
            "net/minecraft/class_5350",
        ],
        methods: &[
            "reloadResources",
            "loadResources",
            "reload",
            "method_29439",
            "method_29466",
            "reloadResources(Ljava/util/Collection;)Ljava/util/concurrent/CompletableFuture;",
            "loadResources(Lnet/minecraft/server/packs/resources/ResourceManager;Lnet/minecraft/core/LayeredRegistryAccess;Lnet/minecraft/world/flag/FeatureFlagSet;Lnet/minecraft/commands/Commands$CommandSelection;ILjava/util/concurrent/Executor;Ljava/util/concurrent/Executor;)Ljava/util/concurrent/CompletableFuture;",
        ],
        pre: StandardEventHook::ResourceReload,
        post: StandardEventHook::ResourceReload,
    },
    // Map data sync: `MapItemSavedData.load` / `save` / `checkBanners`
    // (yarn `MapState` `fromNbt` = method_32371; `save` is inherited from
    // `SavedData`/`PersistentState` = method_17919).
    StandardTarget {
        classes: &[
            "net/minecraft/world/level/saveddata/maps/MapItemSavedData",
            "net/minecraft/class_22",
        ],
        methods: &[
            "load",
            "save",
            "checkBanners",
            "fromNbt",
            "method_32371",
            "method_17919",
            "load(Lnet/minecraft/nbt/CompoundTag;Lnet/minecraft/core/HolderLookup$Provider;)Lnet/minecraft/world/level/saveddata/maps/MapItemSavedData;",
            "save(Lnet/minecraft/nbt/CompoundTag;Lnet/minecraft/core/HolderLookup$Provider;)V",
            "checkBanners(Lnet/minecraft/world/level/BlockGetter;II)V",
        ],
        pre: StandardEventHook::MapDataSync,
        post: StandardEventHook::MapDataSync,
    },
    // Tree soil query: `Feature.isGrassOrDirt` (yarn `isSoil` =
    // method_23396 / method_27368 — both overloads) and
    // `TrunkPlacer.setDirtAt` (yarn `setToDirt` = method_27400).
    StandardTarget {
        classes: &[
            "net/minecraft/world/level/levelgen/feature/Feature",
            "net/minecraft/world/level/levelgen/feature/trunkplacers/TrunkPlacer",
            "net/minecraft/class_3031",
            "net/minecraft/class_5141",
        ],
        methods: &[
            "isGrassOrDirt",
            "isSoil",
            "setDirtAt",
            "setToDirt",
            "method_23396",
            "method_27368",
            "method_27400",
        ],
        pre: StandardEventHook::TreeSoilQuery,
        post: StandardEventHook::TreeSoilQuery,
    },
    // Loot bonus-count roll: `EnchantedCountIncreaseFunction.run` —
    // Mojmap name of yarn `EnchantedCountIncreaseLootFunction` (class_125),
    // whose `run`/`process` (method_522) applies the count bonus.
    StandardTarget {
        classes: &[
            "net/minecraft/world/level/storage/loot/functions/EnchantedCountIncreaseFunction",
            "net/minecraft/loot/function/EnchantedCountIncreaseLootFunction",
            "net/minecraft/class_125",
        ],
        methods: &[
            "run",
            "process",
            "method_522",
            "run(Lnet/minecraft/world/item/ItemStack;Lnet/minecraft/world/level/storage/loot/LootContext;)Lnet/minecraft/world/item/ItemStack;",
        ],
        pre: StandardEventHook::LootBonusRoll,
        post: StandardEventHook::LootBonusRoll,
    },
    // Structure piece placement: `SinglePoolElement.place` (yarn
    // `StructurePoolElement.generate` = method_16626 on the shared parent;
    // intermediary numbers are hierarchy-shared so the override on
    // SinglePoolElement class_3781 carries the same number).
    StandardTarget {
        classes: &[
            "net/minecraft/world/level/levelgen/structure/pools/SinglePoolElement",
            "net/minecraft/structure/pool/SinglePoolElement",
            "net/minecraft/class_3781",
        ],
        methods: &[
            "place",
            "generate",
            "method_16626",
            "place(Lnet/minecraft/world/level/levelgen/structure/templatesystem/StructureTemplateManager;Lnet/minecraft/world/level/WorldGenLevel;Lnet/minecraft/world/level/StructureManager;Lnet/minecraft/world/level/chunk/ChunkGenerator;Lnet/minecraft/core/BlockPos;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Rotation;Lnet/minecraft/world/level/levelgen/structure/BoundingBox;Lnet/minecraft/util/RandomSource;Lnet/minecraft/world/level/levelgen/structure/templatesystem/LiquidSettings;Z)Z",
        ],
        pre: StandardEventHook::StructurePiecePlace,
        post: StandardEventHook::StructurePiecePlace,
    },
    // AI goal registration: `Mob.registerGoals` (class_1308.method_5987).
    // Single-phase: the event describes "this entity built its goal table",
    // and a `TAIL`/`RETURN` site is the natural place to observe it.
    StandardTarget {
        classes: &["net/minecraft/world/entity/Mob", "net/minecraft/class_1308"],
        methods: &[
            "registerGoals",
            "method_5987",
            "registerGoals()V",
        ],
        pre: StandardEventHook::EntityGoalsRegister,
        post: StandardEventHook::EntityGoalsRegister,
    },
];

/// Normalize a `target_class` to `a/b/C` internal form: strips an optional
/// `L...;` descriptor wrapper and maps `.` to `/` so Mojang dot names, slash
/// names, descriptors, and Intermediary names all compare equal.
fn normalize_class(name: &str) -> String {
    let mut normalized = name.trim();
    if let Some(inner) = normalized
        .strip_prefix('L')
        .and_then(|s| s.strip_suffix(';'))
    {
        normalized = inner;
    }
    normalized.replace('.', "/")
}

/// Where a resolved injection point lands relative to the vanilla body.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Pre,
    Post,
}

/// Look up `(target_class, target_method)` in [`STANDARD_TARGETS`].
fn lookup_target(target_class: &str, target_method: &str) -> Option<&'static StandardTarget> {
    let class = normalize_class(target_class);
    let method = target_method.trim();
    STANDARD_TARGETS
        .iter()
        .find(|t| t.classes.contains(&class.as_str()) && t.methods.contains(&method))
}

/// The canonical hooks whose verified vanilla targets *return a value*:
/// `Item.useOn` (`InteractionResult`), `Player.canEat`,
/// `FenceBlock.connectsTo`, `CampfireBlock.isSmokeSource`,
/// `CropBlock`/`StemBlock.mayPlaceOn`, `FlowingFluid.canPassThrough`
/// (`Z`), and `MinecraftServer.reloadResources` /
/// `ReloadableServerResources.loadResources` (`CompletableFuture`). A
/// `cancellable = true` `TAIL`/`RETURN` site on one of these is a
/// standard `CallbackInfoReturnable.setReturnValue` override and lifts
/// as [`LiftedHookKind::ReturnValueOverride`]; a cancellable post hook
/// on anything else (every `V` target) still fails closed as
/// [`UnliftableReason::NonCancellablePostHook`].
const RETURN_VALUE_HOOKS: &[StandardEventHook] = &[
    StandardEventHook::ItemUseOnBlock,
    StandardEventHook::PlayerCanEatQuery,
    StandardEventHook::BlockConnectQuery,
    StandardEventHook::CampfireSmokeQuery,
    StandardEventHook::PlantPlaceQuery,
    StandardEventHook::FluidPassQuery,
    StandardEventHook::ResourceReload,
];

// ---------------------------------------------------------------------------
// Allowlisted `@At("INVOKE")` / `@At("FIELD")` injection points
// ---------------------------------------------------------------------------

/// One allowlisted `@At("INVOKE")` rule: a verified vanilla lifecycle
/// method, the verified callee whose invocation marks the injection point,
/// and the standard hook that point lowers onto.
///
/// Clean-room note: like [`STANDARD_TARGETS`] this is factual mapping data
/// (vanilla class and method names) only.
pub struct InvokePointRule {
    /// Target classes, normalized to `a/b/C` form.
    pub classes: &'static [&'static str],
    /// Target methods (Mojang / Intermediary / Yarn spellings).
    pub methods: &'static [&'static str],
    /// Callee classes named by the `@At` target, normalized.
    pub callee_classes: &'static [&'static str],
    /// Callee method named by the `@At` target.
    pub callee_methods: &'static [&'static str],
    /// Hook the injection point binds.
    pub hook: StandardEventHook,
}

/// The allowlisted `@At("INVOKE")` table. Every row names a call whose
/// position inside the vanilla body identifies the lifecycle moment
/// exactly; an unlisted callee stays
/// [`UnliftableReason::UnsupportedInjectPoint`].
pub const INVOKE_POINT_RULES: &[InvokePointRule] = &[
    // The damage amount is applied: `LivingEntity.hurt` calls
    // `actuallyHurt`, which runs the armor/enchantment reducers first.
    InvokePointRule {
        classes: &[
            "net/minecraft/world/entity/LivingEntity",
            "net/minecraft/class_1309",
        ],
        methods: &["hurt", "damage", "method_5643"],
        callee_classes: &[
            "net/minecraft/world/entity/LivingEntity",
            "net/minecraft/class_1309",
        ],
        callee_methods: &[
            "actuallyHurt",
            "applyArmorCalculations",
            "getDamageAfterArmorAbsorb",
            "getDamageAfterMagicAbsorb",
            "getDamageAfterAbsorb",
            "method_6074",
            "method_6052",
            "method_6096",
        ],
        hook: StandardEventHook::EntityDamageApply,
    },
    // Block break: `ServerPlayerGameMode.destroyBlock` asks the block
    // whether the player may break it before the block is removed.
    InvokePointRule {
        classes: &[
            "net/minecraft/server/level/ServerPlayerGameMode",
            "net/minecraft/class_3225",
        ],
        methods: &["destroyBlock", "tryBreakBlock", "method_14266"],
        callee_classes: &[
            "net/minecraft/world/level/block/Block",
            "net/minecraft/world/level/block/state/BlockBehaviour",
            "net/minecraft/class_2248",
            "net/minecraft/class_4970",
        ],
        callee_methods: &["playerWillDestroy", "method_9576"],
        hook: StandardEventHook::BlockBreakPre,
    },
    // Player tick: the food/regeneration tick runs inside `Player.tick`.
    InvokePointRule {
        classes: &[
            "net/minecraft/world/entity/player/Player",
            "net/minecraft/server/level/ServerPlayer",
            "net/minecraft/class_1657",
            "net/minecraft/class_3222",
        ],
        methods: &[
            "tick",
            "doTick",
            "playerTick",
            "method_5773",
            "method_14226",
        ],
        callee_classes: &[
            "net/minecraft/world/food/FoodData",
            "net/minecraft/class_1702",
        ],
        callee_methods: &["tick", "method_6003"],
        hook: StandardEventHook::PlayerFoodTick,
    },
    // Block entity tick: the level's `tickBlockEntities` loop calls each
    // ticking block entity exactly once per level tick.
    InvokePointRule {
        classes: &[
            "net/minecraft/world/level/Level",
            "net/minecraft/server/level/ServerLevel",
            "net/minecraft/class_1937",
            "net/minecraft/class_3218",
        ],
        methods: &[
            "tickBlockEntities",
            "method_18471",
            "tickBlockEntities()V",
        ],
        callee_classes: &[
            "net/minecraft/world/level/block/entity/TickingBlockEntity",
            "net/minecraft/class_5562",
        ],
        callee_methods: &["tick", "method_31715"],
        hook: StandardEventHook::BlockEntityTick,
    },
    // Living death: `die` drops the death loot after the entity is
    // marked dead, which is the moment `EntityDeath` describes.
    InvokePointRule {
        classes: &[
            "net/minecraft/world/entity/LivingEntity",
            "net/minecraft/class_1309",
        ],
        methods: &["die", "method_6078"],
        callee_classes: &[
            "net/minecraft/world/entity/LivingEntity",
            "net/minecraft/class_1309",
        ],
        callee_methods: &[
            "dropAllDeathLoot",
            "dropDeathLoot",
            "method_16080",
            "method_6099",
        ],
        hook: StandardEventHook::EntityDeath,
    },
];

/// One allowlisted `@At("FIELD")` rule: a verified vanilla lifecycle
/// method plus the stored field whose access marks the injection point.
pub struct FieldPointRule {
    /// Target classes, normalized to `a/b/C` form.
    pub classes: &'static [&'static str],
    /// Target methods (Mojang / Intermediary / Yarn spellings).
    pub methods: &'static [&'static str],
    /// Accepted field names.
    pub fields: &'static [&'static str],
    /// Hook the injection point binds.
    pub hook: StandardEventHook,
}

/// The allowlisted `@At("FIELD")` table. Each row names a plain stored
/// field read at the start of the vanilla body, so the access marks the
/// same moment the row's hook already describes. Anything else — an
/// object-graph read, a write, or a field outside this table — stays
/// [`UnliftableReason::UnsupportedInjectPoint`].
pub const FIELD_POINT_RULES: &[FieldPointRule] = &[
    // `LivingEntity.hurt` reads the invulnerability window before it
    // decides whether any damage lands at all.
    FieldPointRule {
        classes: &[
            "net/minecraft/world/entity/LivingEntity",
            "net/minecraft/class_1309",
        ],
        methods: &["hurt", "damage", "method_5643"],
        fields: &["invulnerableTime", "field_6008"],
        hook: StandardEventHook::EntityDamagePre,
    },
    // `ServerPlayerGameMode.destroyBlock` reads its level before it
    // touches the block.
    FieldPointRule {
        classes: &[
            "net/minecraft/server/level/ServerPlayerGameMode",
            "net/minecraft/class_3225",
        ],
        methods: &["destroyBlock", "tryBreakBlock", "method_14266"],
        fields: &["level", "field_19314"],
        hook: StandardEventHook::BlockBreakPre,
    },
    // `BlockItem.place` reads its level before it resolves the placement.
    FieldPointRule {
        classes: &["net/minecraft/world/item/BlockItem", "net/minecraft/class_1747"],
        methods: &["place", "placeBlock", "method_7712", "method_7708"],
        fields: &["level", "field_7900"],
        hook: StandardEventHook::BlockPlacePre,
    },
];

/// One resolved open-world hook target: the vanilla method, the exact
/// injection point inside it, and the standard hook that point lowers
/// onto. This is the descriptor form the lifter uses for every
/// `@At("INVOKE")`/`@At("FIELD")` binding, so an operator report names the
/// real target instead of only the coarse event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicHookPoint {
    /// Normalized target class (`a/b/C`).
    pub target_class: String,
    /// Target method name.
    pub target_method: String,
    /// Canonical `INVOKE(...)` / `FIELD(...)` injection point.
    pub injection_point: String,
    /// Hook the point binds.
    pub hook: StandardEventHook,
}

impl fmt::Display for DynamicHookPoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}#{} @At({}) => {}",
            self.target_class, self.target_method, self.injection_point, self.hook
        )
    }
}

/// Split one `@At` target detail into `(class, member)`.
///
/// Accepted spellings — all of them forms real mods write:
/// `Lnet/minecraft/…/LivingEntity;actuallyHurt(F)V`,
/// `net/minecraft/…/LivingEntity#actuallyHurt`,
/// `net/minecraft/…/LivingEntity::actuallyHurt`,
/// `net.minecraft.…LivingEntity.actuallyHurt`, and the slash form with any
/// of those separators. A detail without a member separator, or with an
/// empty class or member, returns `None` (fail closed).
fn parse_injection_target(detail: &str) -> Option<(String, String)> {
    let detail = detail.trim();
    if detail.is_empty() {
        return None;
    }
    let (class, rest) = if let Some(at) = detail.find(';') {
        (detail.get(..at)?, detail.get(at + 1..)?)
    } else if let Some(at) = detail.find("::") {
        (detail.get(..at)?, detail.get(at + 2..)?)
    } else if let Some(at) = detail.find('#') {
        (detail.get(..at)?, detail.get(at + 1..)?)
    } else {
        let at = detail.rfind('.')?;
        (detail.get(..at)?, detail.get(at + 1..)?)
    };
    // Drop a trailing method descriptor: `actuallyHurt(F)V` -> `actuallyHurt`.
    let member = match rest.find('(') {
        Some(at) => rest.get(..at)?,
        None => rest,
    };
    let class = class.strip_prefix('L').unwrap_or(class).trim();
    let member = member.trim();
    if class.is_empty() || member.is_empty() || member.contains('/') {
        return None;
    }
    Some((normalize_class(class), member.to_string()))
}

/// Resolve an allowlisted `@At("INVOKE")` point.
pub fn resolve_invoke_point(
    target_class: &str,
    target_method: &str,
    detail: &str,
) -> Option<DynamicHookPoint> {
    let class = normalize_class(target_class);
    let method = target_method.trim();
    let (callee_class, callee_method) = parse_injection_target(detail)?;
    let rule = INVOKE_POINT_RULES.iter().find(|rule| {
        rule.classes.contains(&class.as_str())
            && rule.methods.contains(&method)
            && rule.callee_classes.contains(&callee_class.as_str())
            && rule.callee_methods.contains(&callee_method.as_str())
    })?;
    Some(DynamicHookPoint {
        target_class: class,
        target_method: method.to_string(),
        injection_point: format!("INVOKE({callee_class}#{callee_method})"),
        hook: rule.hook,
    })
}

/// Resolve an allowlisted `@At("FIELD")` point.
pub fn resolve_field_point(
    target_class: &str,
    target_method: &str,
    detail: &str,
) -> Option<DynamicHookPoint> {
    let class = normalize_class(target_class);
    let method = target_method.trim();
    let (field_class, field_name) = parse_injection_target(detail)?;
    let rule = FIELD_POINT_RULES.iter().find(|rule| {
        rule.classes.contains(&class.as_str())
            && rule.methods.contains(&method)
            && rule.fields.contains(&field_name.as_str())
    })?;
    Some(DynamicHookPoint {
        target_class: class,
        target_method: method.to_string(),
        injection_point: format!("FIELD({field_class}#{field_name})"),
        hook: rule.hook,
    })
}

/// `true` when `hook` observes a vanilla method that returns a value, so a
/// post-phase override (`CallbackInfoReturnable.setReturnValue`, MixinExtras
/// `@ModifyReturnValue`) is representable.
pub fn hook_returns_value(hook: StandardEventHook) -> bool {
    RETURN_VALUE_HOOKS.contains(&hook)
}

/// Lift one site to a standard event binding, or fail closed with the exact
/// reason. Check order: annotation → locals capture → injection point →
/// target table → post-hook cancellability. The `(target_class,
/// target_method)` pair is first normalized through `mappings`
/// (Intermediary → canonical `named` resolution, including the built-in
/// hook anchors), so a Fabric Intermediary name and its NeoForge Mojmap
/// equivalent judge against the *same* `STANDARD_TARGETS` row.
fn lift_site(
    site: &MixinSite,
    mappings: &TinyV2MappingTable,
) -> Result<LiftedBinding, UnliftableReason> {
    // A scanner that predates an annotation reports it as
    // `Unknown("<descriptor>")`. Re-classify such a name through
    // [`mixin_annotation_kind_from_descriptor`] so a known annotation is
    // never rejected only because the producer did not know it yet; a name
    // that still does not resolve stays `Unknown` and fails closed.
    let annotation = match &site.annotation {
        MixinAnnotationKind::Unknown(name) => {
            mixin_annotation_kind_from_descriptor(name).unwrap_or_else(|| site.annotation.clone())
        }
        other => other.clone(),
    };
    match annotation {
        MixinAnnotationKind::Inject => lift_inject_site(site, mappings),
        MixinAnnotationKind::ModifyReturnValue => lift_modify_return_value_site(site, mappings),
        _ => Err(UnliftableReason::UnsupportedAnnotation),
    }
}

/// Lift a `HEAD`/`TAIL`/`RETURN` `@Inject`, or one of the allowlisted
/// `@At("INVOKE")`/`@At("FIELD")` points.
fn lift_inject_site(
    site: &MixinSite,
    mappings: &TinyV2MappingTable,
) -> Result<LiftedBinding, UnliftableReason> {
    if site.captures_locals {
        return Err(UnliftableReason::CapturesLocals);
    }
    let (canonical_class, canonical_method) =
        mappings.canonical_target(&site.target_class, &site.target_method);
    // `@At("INVOKE")`/`@At("FIELD")` bind a body-internal observation. It
    // cannot cancel the vanilla method, so a cancellable site there fails
    // closed instead of pretending the hook could take the call back.
    match &site.at {
        Some(InjectPoint::Invoke(detail)) => {
            let point =
                resolve_invoke_point(&canonical_class, canonical_method, detail)
                    .ok_or(UnliftableReason::UnsupportedInjectPoint)?;
            if site.cancellable {
                return Err(UnliftableReason::NonCancellablePostHook);
            }
            return Ok(LiftedBinding {
                site: site.clone(),
                hook: point.hook,
                cancellable: false,
                kind: LiftedHookKind::Standard,
            });
        }
        Some(InjectPoint::Field(detail)) => {
            let point =
                resolve_field_point(&canonical_class, canonical_method, detail)
                    .ok_or(UnliftableReason::UnsupportedInjectPoint)?;
            if site.cancellable {
                return Err(UnliftableReason::NonCancellablePostHook);
            }
            return Ok(LiftedBinding {
                site: site.clone(),
                hook: point.hook,
                cancellable: false,
                kind: LiftedHookKind::Standard,
            });
        }
        _ => {}
    }
    let phase = match site.at {
        Some(InjectPoint::Head) => Phase::Pre,
        Some(InjectPoint::Tail) | Some(InjectPoint::Return) => Phase::Post,
        _ => return Err(UnliftableReason::UnsupportedInjectPoint),
    };
    let target =
        lookup_target(&canonical_class, canonical_method).ok_or(UnliftableReason::UnknownTarget)?;
    let hook = match phase {
        Phase::Pre => target.pre,
        Phase::Post => target.post,
    };
    // A `TAIL`/`RETURN` handler runs after the vanilla work, so cancelling
    // it could never take the action back — unless the verified target
    // returns a value, where `setReturnValue` is a standard override the
    // hook can reproduce. Every other post cancellation still fails closed.
    let mut kind = LiftedHookKind::Standard;
    if site.cancellable && phase == Phase::Post {
        if hook_returns_value(hook) {
            kind = LiftedHookKind::ReturnValueOverride;
        } else {
            return Err(UnliftableReason::NonCancellablePostHook);
        }
    }
    Ok(LiftedBinding {
        site: site.clone(),
        hook,
        cancellable: site.cancellable,
        kind,
    })
}

/// Lift a MixinExtras `@ModifyReturnValue` site.
///
/// The annotation's whole contract is "replace the value the vanilla method
/// is about to return", which is exactly a
/// [`LiftedHookKind::ReturnValueOverride`] binding. It therefore needs a
/// target whose vanilla method returns a value; on a `void` target the site
/// fails closed as [`UnliftableReason::ReturnValueRequired`] rather than
/// degrading into a no-op. `@ModifyReturnValue` carries no `@At`, so the
/// site's injection point is not consulted.
fn lift_modify_return_value_site(
    site: &MixinSite,
    mappings: &TinyV2MappingTable,
) -> Result<LiftedBinding, UnliftableReason> {
    if site.captures_locals {
        return Err(UnliftableReason::CapturesLocals);
    }
    let (canonical_class, canonical_method) =
        mappings.canonical_target(&site.target_class, &site.target_method);
    let target =
        lookup_target(&canonical_class, canonical_method).ok_or(UnliftableReason::UnknownTarget)?;
    if !hook_returns_value(target.post) {
        return Err(UnliftableReason::ReturnValueRequired);
    }
    Ok(LiftedBinding {
        site: site.clone(),
        hook: target.post,
        cancellable: true,
        kind: LiftedHookKind::ReturnValueOverride,
    })
}

/// Lift a mod's complete extracted Mixin surface to standard event hooks.
///
/// Returns [`MixinLiftVerdict::FullyLiftable`] only when *every* site maps
/// cleanly; an empty `sites` slice yields `FullyLiftable(vec![])`. A single
/// unliftable site flips the verdict to
/// [`MixinLiftVerdict::RequiresFallback`], preserving both the lifted
/// bindings and every rejected site with its reason for diagnostics.
///
/// Target names resolve through the built-in canonical Intermediary→Mojmap
/// hook anchors (`TinyV2MappingTable::default()`), so Fabric Intermediary
/// sites lift to the exact same hooks as NeoForge Mojmap sites even when no
/// `.tiny` document was supplied.
pub fn lift_mixin_sites(sites: &[MixinSite]) -> MixinLiftVerdict {
    lift_mixin_sites_with_mappings(sites, &TinyV2MappingTable::default())
}

/// [`lift_mixin_sites`] with an explicit Intermediary→canonical mapping
/// table merged in (e.g. a `*.tiny` document found inside the mod JAR).
/// The table only *renames* lookup keys — the fail-closed
/// `STANDARD_TARGETS` table still decides every hook, so mappings can
/// never promote an otherwise unmapped target.
pub fn lift_mixin_sites_with_mappings(
    sites: &[MixinSite],
    mappings: &TinyV2MappingTable,
) -> MixinLiftVerdict {
    let mut lifted = Vec::with_capacity(sites.len());
    let mut unliftable = Vec::new();
    for site in sites {
        match lift_site(site, mappings) {
            Ok(binding) => lifted.push(binding),
            Err(reason) => unliftable.push((site.clone(), reason)),
        }
    }
    if unliftable.is_empty() {
        MixinLiftVerdict::FullyLiftable(lifted)
    } else {
        MixinLiftVerdict::RequiresFallback { lifted, unliftable }
    }
}

fn describe_site(site: &MixinSite) -> String {
    let at = site
        .at
        .as_ref()
        .map(|p| p.to_string())
        .unwrap_or_else(|| "<none>".to_string());
    format!(
        "{} -> {}#{} {} @At({})",
        site.mixin_class, site.target_class, site.target_method, site.annotation, at
    )
}

// ---------------------------------------------------------------------------
// Real NeoForge 1.21.1 / Fabric API 1.21.1 event descriptors
// ---------------------------------------------------------------------------

/// One row of the real-loader event table: normalized internal names of a
/// NeoForge 1.21.1 event or Fabric API 1.21.1 callback bound to the
/// [`StandardEventHook`] it lowers onto.
struct EventDescriptorRow {
    classes: &'static [&'static str],
    hook: StandardEventHook,
}

/// Real NeoForge 1.21.1 `net.neoforged.neoforge.event.*` events and Fabric
/// API 1.21.1 `net.fabricmc.fabric.api.event.*` callbacks, mapped to the
/// standard hook a subscription lowers onto. Legacy `net.minecraftforge`
/// damage events are kept for parity with the bounded VM's host-call
/// allowlist. Names are normalized internal names (slash form) — the
/// dotted, `L...;` descriptor, and full method-descriptor spellings all
/// resolve through [`event_descriptor_hook`].
///
/// Clean-room note: like [`STANDARD_TARGETS`], this is factual mapping data
/// (public API class names) only.
const EVENT_DESCRIPTOR_HOOKS: &[EventDescriptorRow] = &[
    EventDescriptorRow {
        classes: &[
            "net/neoforged/neoforge/event/level/BlockEvent$BreakEvent",
            "net/fabricmc/fabric/api/event/player/PlayerBlockBreakEvents$Before",
        ],
        hook: StandardEventHook::BlockBreakPre,
    },
    EventDescriptorRow {
        classes: &["net/fabricmc/fabric/api/event/player/PlayerBlockBreakEvents$After"],
        hook: StandardEventHook::BlockBreakPost,
    },
    EventDescriptorRow {
        classes: &[
            "net/neoforged/neoforge/event/level/BlockEvent$EntityPlaceEvent",
            "net/neoforged/neoforge/event/level/BlockEvent$EntityMultiPlaceEvent",
        ],
        hook: StandardEventHook::BlockPlacePre,
    },
    EventDescriptorRow {
        classes: &[
            "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
            "net/fabricmc/fabric/api/event/player/UseBlockCallback",
        ],
        hook: StandardEventHook::BlockInteract,
    },
    EventDescriptorRow {
        classes: &[
            "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickItem",
            "net/fabricmc/fabric/api/event/player/UseItemCallback",
        ],
        hook: StandardEventHook::ItemUse,
    },
    EventDescriptorRow {
        classes: &["net/fabricmc/fabric/api/event/player/AttackEntityCallback"],
        hook: StandardEventHook::EntityAttack,
    },
    EventDescriptorRow {
        classes: &[
            "net/neoforged/neoforge/event/entity/living/LivingDamageEvent",
            "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Pre",
            "net/minecraftforge/event/entity/living/LivingDamageEvent",
            "net/minecraftforge/event/entity/living/LivingHurtEvent",
        ],
        hook: StandardEventHook::EntityDamagePre,
    },
    EventDescriptorRow {
        classes: &["net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Post"],
        hook: StandardEventHook::EntityDamagePost,
    },
    EventDescriptorRow {
        classes: &["net/neoforged/neoforge/event/entity/living/LivingDeathEvent"],
        hook: StandardEventHook::EntityDeath,
    },
    EventDescriptorRow {
        classes: &[
            "net/neoforged/neoforge/event/tick/ServerTickEvent$Pre",
            "net/fabricmc/fabric/api/event/lifecycle/ServerTickEvents$StartTick",
        ],
        hook: StandardEventHook::ServerTickPre,
    },
    EventDescriptorRow {
        classes: &[
            "net/neoforged/neoforge/event/tick/ServerTickEvent$Post",
            "net/fabricmc/fabric/api/event/lifecycle/ServerTickEvents$EndTick",
        ],
        hook: StandardEventHook::ServerTickPost,
    },
    EventDescriptorRow {
        classes: &["net/neoforged/neoforge/event/entity/EntityJoinLevelEvent"],
        hook: StandardEventHook::EntityJoinLevel,
    },
    EventDescriptorRow {
        classes: &[
            "net/neoforged/neoforge/event/RegisterCommandsEvent",
            "net/fabricmc/fabric/api/command/v2/CommandRegistrationCallback",
        ],
        hook: StandardEventHook::CommandRegister,
    },
];

/// Normalize one event/callback spelling to an internal name: bare
/// internal (`net/neoforged/.../BreakEvent`), dotted
/// (`net.neoforged...BreakEvent`), class descriptor (`Lnet/.../X;`), or a
/// full method descriptor whose first reference parameter is the event
/// (`(Lnet/.../BreakEvent;)V` → `net/.../BreakEvent`). Primitive or
/// parameterless forms yield `None` — fail-closed.
fn normalize_event_descriptor(descriptor: &str) -> Option<String> {
    let descriptor = descriptor.trim();
    if let Some(rest) = descriptor.strip_prefix('(') {
        // Method descriptor: the hookable form is a single leading
        // reference parameter — `(Lpkg/Class;...)`.
        let rest = rest.strip_prefix('L')?;
        let end = rest.find(';')?;
        return Some(rest[..end].to_string());
    }
    if let Some(inner) = descriptor
        .strip_prefix('L')
        .and_then(|s| s.strip_suffix(';'))
    {
        return Some(inner.to_string());
    }
    if descriptor.is_empty() {
        return None;
    }
    Some(descriptor.replace('.', "/"))
}

/// Lower a real NeoForge 1.21.1 or Fabric API 1.21.1 event/callback JVM
/// descriptor to its [`StandardEventHook`]. Accepts a bare internal name,
/// a `L...;` descriptor, a dotted name, or a full method descriptor (the
/// first `L...;` parameter is taken as the event). Anything outside the
/// table returns `None` — fail-closed, never a guessed hook.
pub fn event_descriptor_hook(descriptor: &str) -> Option<StandardEventHook> {
    let internal = normalize_event_descriptor(descriptor)?;
    EVENT_DESCRIPTOR_HOOKS
        .iter()
        .find(|row| row.classes.contains(&internal.as_str()))
        .map(|row| row.hook)
}

// ---------------------------------------------------------------------------
// Safe read-only `@Accessor` lifting
// ---------------------------------------------------------------------------

/// Why one `@Accessor` site cannot lift natively — the structured reason
/// the shim plan and the adaptation report carry so the rejection is
/// never a silent drop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessorRejection {
    /// A `set*`-named method or a `(T)V` signature — mutating field writes
    /// never lift onto a native read-only plan.
    MutatingSetter,
    /// The site is not an `@Accessor` method at all.
    NotAnAccessor,
    /// The handler shape does not prove a read-only getter — missing
    /// `get*`/`is*` prefix, a `()V`/parametered signature, or a missing
    /// descriptor.
    OpaqueSignature,
    /// `(target class, field)` is outside the verified safe read-only
    /// table — unknown private fields stay unliftable.
    UnknownField,
}

impl AccessorRejection {
    /// Stable operator-facing reason.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MutatingSetter => {
                "mutating @Accessor setter — field writes never lift natively"
            }
            Self::NotAnAccessor => "not an @Accessor site",
            Self::OpaqueSignature => {
                "handler is not a provably read-only getter (expected a `get*`/`is*` name and a `()T` signature)"
            }
            Self::UnknownField => {
                "field is outside the verified safe read-only table"
            }
        }
    }
}

impl fmt::Display for AccessorRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The value kind a lifted read-only field access produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessorValueKind {
    Int,
    Float,
    /// An opaque object reference (`block`, `gameMode`, ...).
    Ref,
}

/// One read-only `@Accessor` getter proven to read a known-safe vanilla
/// field natively — no JVM needed for the field read itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiftedAccessorBinding {
    /// The accessor site this binding covers.
    pub site: MixinSite,
    /// Canonical `Class#field` display (`Entity#yRot`).
    pub field: String,
    /// Kind of value the read produces.
    pub value_kind: AccessorValueKind,
    /// Execution tier the binding satisfies — a pure native field read.
    pub tier: crate::fallback::ExecutionTier,
}

/// The deterministic plan [`lift_accessor_sites`] produces: every lifted
/// read-only getter binding plus every rejected site with its structured
/// reason. Callers fold [`Self::tier`] into the mod's execution plan —
/// fully lifted means `UniversalNative` for the accessor surface;
/// anything rejected forces `RequiresFallback` for it.
#[derive(Clone, Debug, Default)]
pub struct LiftedAccessorPlan {
    /// Proven read-only getter bindings, in site order.
    pub bindings: Vec<LiftedAccessorBinding>,
    /// Sites that stay unliftable, each with its structured reason.
    pub rejected: Vec<(MixinSite, AccessorRejection)>,
}

impl LiftedAccessorPlan {
    /// `true` when every presented `@Accessor` site lifted.
    pub fn is_fully_lifted(&self) -> bool {
        self.rejected.is_empty()
    }

    /// The execution tier the accessor surface satisfies: a fully lifted
    /// non-empty plan needs no JVM (`UniversalNative`); anything rejected
    /// forces the accessor surface to `RequiresFallback`.
    pub fn tier(&self) -> crate::fallback::ExecutionTier {
        if self.rejected.is_empty() && !self.bindings.is_empty() {
            crate::fallback::ExecutionTier::UniversalNative
        } else {
            crate::fallback::ExecutionTier::RequiresFallback
        }
    }
}

/// One verified safe read-only vanilla field an `@Accessor` getter may
/// lift onto — a row of (normalized class names, accepted field names,
/// canonical `Class#field`, value kind). Names are factual mapping data
/// only.
struct SafeAccessorField {
    classes: &'static [&'static str],
    fields: &'static [&'static str],
    canonical: &'static str,
    kind: AccessorValueKind,
}

/// The verified safe read-only field table. Each row names a vanilla
/// field that is a plain stored value (never a derived or mutating view)
/// safe for a native read proxy: entity pose/flags, held-item count,
/// block-state owner, health, and the player game-mode. Mojang and Fabric
/// Intermediary class names are accepted; the field name itself is the
/// Mojang name mods actually write in `@Accessor("yRot")`.
const SAFE_ACCESSOR_FIELDS: &[SafeAccessorField] = &[
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        fields: &["yRot"],
        canonical: "Entity#yRot",
        kind: AccessorValueKind::Float,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        fields: &["xRot"],
        canonical: "Entity#xRot",
        kind: AccessorValueKind::Float,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        fields: &["onGround"],
        canonical: "Entity#onGround",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/entity/LivingEntity",
            "net/minecraft/class_1309",
        ],
        fields: &["health"],
        canonical: "LivingEntity#health",
        kind: AccessorValueKind::Float,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/level/block/state/BlockState",
            "net/minecraft/world/level/block/state/BlockBehaviour$BlockStateBase",
            "net/minecraft/class_2680",
        ],
        fields: &["block"],
        canonical: "BlockState#block",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/item/ItemStack",
            "net/minecraft/class_1799",
        ],
        fields: &["count"],
        canonical: "ItemStack#count",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/server/level/ServerPlayer",
            "net/minecraft/class_3222",
        ],
        fields: &["gameMode"],
        canonical: "ServerPlayer#gameMode",
        kind: AccessorValueKind::Ref,
    },
    // -------------------------------------------------------------------
    // Additional plain stored fields real production mods read through
    // read-only accessors. Every row is a stored field — never a derived
    // or mutating view — so the native read proxy is exact. `set*`
    // handlers on any of these still fail closed as `MutatingSetter`.
    // -------------------------------------------------------------------
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/level/block/ConcretePowderBlock",
            "net/minecraft/class_2292",
        ],
        fields: &["concrete"],
        canonical: "ConcretePowderBlock#concrete",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/inventory/Slot",
            "net/minecraft/class_1735",
        ],
        fields: &["x"],
        canonical: "Slot#x",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/inventory/Slot",
            "net/minecraft/class_1735",
        ],
        fields: &["y"],
        canonical: "Slot#y",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/entity/vehicle/MinecartFurnace",
            "net/minecraft/class_1696",
        ],
        fields: &["fuel"],
        canonical: "MinecartFurnace#fuel",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/entity/item/ItemEntity",
            "net/minecraft/class_1542",
        ],
        fields: &["health"],
        canonical: "ItemEntity#health",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/effect/MobEffectInstance",
            "net/minecraft/class_1293",
        ],
        fields: &["hiddenEffect"],
        canonical: "MobEffectInstance#hiddenEffect",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/nbt/NbtAccounter",
            "net/minecraft/class_2505",
        ],
        fields: &["usage"],
        canonical: "NbtAccounter#usage",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/item/alchemy/PotionBrewing",
            "net/minecraft/class_1845",
        ],
        fields: &["potionMixes"],
        canonical: "PotionBrewing#potionMixes",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/item/alchemy/PotionBrewing",
            "net/minecraft/class_1845",
        ],
        fields: &["containerMixes"],
        canonical: "PotionBrewing#containerMixes",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/core/MappedRegistry",
            "net/minecraft/class_2370",
        ],
        fields: &["toId"],
        canonical: "MappedRegistry#toId",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/core/MappedRegistry",
            "net/minecraft/class_2370",
        ],
        fields: &["byValue"],
        canonical: "MappedRegistry#byValue",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/server/level/ServerLevel",
            "net/minecraft/class_3218",
        ],
        fields: &["entityTickList"],
        canonical: "ServerLevel#entityTickList",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/server/level/ChunkMap",
            "net/minecraft/class_3898",
        ],
        fields: &["entityMap"],
        canonical: "ChunkMap#entityMap",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/server/level/ChunkMap$TrackedEntity",
            "net/minecraft/class_3898$class_3208",
        ],
        fields: &["seenBy"],
        canonical: "ChunkMap$TrackedEntity#seenBy",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/core/dispenser/ProjectileDispenseBehavior",
            "net/minecraft/class_2965",
        ],
        fields: &["projectileItem"],
        canonical: "ProjectileDispenseBehavior#projectileItem",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/core/dispenser/ProjectileDispenseBehavior",
            "net/minecraft/class_2965",
        ],
        fields: &["dispenseConfig"],
        canonical: "ProjectileDispenseBehavior#dispenseConfig",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/item/crafting/ShapedRecipe",
            "net/minecraft/class_1869",
        ],
        fields: &["pattern"],
        canonical: "ShapedRecipe#pattern",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/gametest/framework/GameTestHelper",
            "net/minecraft/class_4516",
        ],
        fields: &["testInfo"],
        canonical: "GameTestHelper#testInfo",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/gametest/framework/GameTestHelper",
            "net/minecraft/class_4516",
        ],
        fields: &["finalCheckAdded"],
        canonical: "GameTestHelper#finalCheckAdded",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/data/models/ItemModelGenerators",
            "net/minecraft/class_4915",
        ],
        fields: &["GENERATED_TRIM_MODELS"],
        canonical: "ItemModelGenerators#GENERATED_TRIM_MODELS",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/level/levelgen/structure/pools/SinglePoolElement",
            "net/minecraft/class_3781",
        ],
        fields: &["template"],
        canonical: "SinglePoolElement#template",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/level/levelgen/structure/pools/StructureTemplatePool",
            "net/minecraft/class_3785",
        ],
        fields: &["rawTemplates"],
        canonical: "StructureTemplatePool#rawTemplates",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/level/levelgen/structure/pools/StructureTemplatePool",
            "net/minecraft/class_3785",
        ],
        fields: &["templates"],
        canonical: "StructureTemplatePool#templates",
        kind: AccessorValueKind::Ref,
    },
    // -------------------------------------------------------------------
    // Diagnostic / state-owner / NeoForge registry plain stored fields.
    // `SystemReport` (yarn `net/minecraft/util/SystemDetails`, class_6396)
    // stores crash-report constants; `StateHolder` (yarn `net/minecraft/
    // state/State`, class_2688) stores the block/item `owner`; the two
    // `net/neoforged/` rows are NeoForge's fluid-interaction registry and
    // item-handler backing list. `set*` handlers on any of these still
    // fail closed as `MutatingSetter`.
    // -------------------------------------------------------------------
    SafeAccessorField {
        classes: &["net/minecraft/SystemReport", "net/minecraft/class_6396"],
        fields: &["OPERATING_SYSTEM"],
        canonical: "SystemReport#OPERATING_SYSTEM",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &["net/minecraft/SystemReport", "net/minecraft/class_6396"],
        fields: &["JAVA_VERSION"],
        canonical: "SystemReport#JAVA_VERSION",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &["net/minecraft/SystemReport", "net/minecraft/class_6396"],
        fields: &["entries"],
        canonical: "SystemReport#entries",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/level/block/state/StateHolder",
            "net/minecraft/class_2688",
        ],
        fields: &["owner"],
        canonical: "StateHolder#owner",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &["net/neoforged/neoforge/fluids/FluidInteractionRegistry"],
        fields: &["INTERACTIONS"],
        canonical: "FluidInteractionRegistry#INTERACTIONS",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &["net/neoforged/neoforge/items/ItemStackHandler"],
        fields: &["stacks"],
        canonical: "ItemStackHandler#stacks",
        kind: AccessorValueKind::Ref,
    },
];

/// Mixin's member-name prefix convention: real mods namespace their
/// generated accessor/invoker handlers as `<modid>$<name>`
/// (`create$getConcrete()`, `my_mod$isActive()`). The `<ident>$` portion
/// is a uniqueness prefix for the mixin — not part of the referenced
/// member name — so it is stripped before the handler shape is judged.
/// Only a well-formed leading identifier is stripped; anything else
/// (`$getX`, `9foo$getX`, a bare name) is returned unchanged and judged
/// on its own merits — fail closed.
fn strip_mixin_member_prefix(name: &str) -> &str {
    let Some((prefix, rest)) = name.split_once('$') else {
        return name;
    };
    let valid = !prefix.is_empty()
        && prefix
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && prefix.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !rest.is_empty();
    if valid {
        rest
    } else {
        name
    }
}

/// Mixin's own field-name inference for an `@Accessor` without a `value`
/// element: strip the `get`/`is`/`set` prefix and lowercase the first
/// remaining character (`getYRot` → `yRot`, `isOnGround` → `onGround`).
/// Real mods also name constant-style fields with an all-uppercase
/// remainder (`getOPERATING_SYSTEM` → `OPERATING_SYSTEM` on
/// `SystemReport`), so the verbatim remainder is a second candidate;
/// both are still judged against the fail-closed allowlist table, never
/// a guessed field.
fn infer_accessor_field_names(handler_name: &str) -> Vec<String> {
    let Some(stripped) = handler_name
        .strip_prefix("get")
        .or_else(|| handler_name.strip_prefix("is"))
        .or_else(|| handler_name.strip_prefix("set"))
    else {
        return Vec::new();
    };
    let mut chars = stripped.chars();
    let Some(first) = chars.next() else {
        return Vec::new();
    };
    let mut names = vec![first.to_lowercase().chain(chars).collect::<String>()];
    if names[0] != stripped {
        names.push(stripped.to_string());
    }
    names
}

/// Classify one `@Accessor` site: a `get*`/`is*` handler with a `()T`
/// (non-void) signature on a table field lifts to a native read binding;
/// `set*`/`(T)V` shapes, opaque signatures, and unknown fields fail
/// closed with their [`AccessorRejection`].
fn lift_accessor_site(site: &MixinSite) -> Result<LiftedAccessorBinding, AccessorRejection> {
    if site.annotation != MixinAnnotationKind::Accessor {
        return Err(AccessorRejection::NotAnAccessor);
    }
    // Real mods name generated accessors `<modid>$get*` — strip the
    // namespace prefix so `create$getConcrete` is judged by its `get` +
    // `()T` getter shape exactly like `getConcrete`.
    let name = strip_mixin_member_prefix(site.handler_name.as_str());
    let descriptor = site.handler_descriptor.as_str();
    // `set` + uppercase is the Mixin setter convention (`setYRot`); a
    // lowercase continuation (`settings`) is just a name.
    if name
        .strip_prefix("set")
        .is_some_and(|rest| rest.chars().next().is_some_and(char::is_uppercase))
    {
        return Err(AccessorRejection::MutatingSetter);
    }
    // `()T` with a non-void T is the only provably read-only shape;
    // the shortest legal form is 3 bytes (`()F`, `()I`).
    let getter_signature =
        descriptor.starts_with("()") && descriptor.len() > 2 && !descriptor.ends_with('V');
    if descriptor.ends_with("V") && !descriptor.starts_with("()") {
        // Any parametered method returning void is a write, named or not.
        return Err(AccessorRejection::MutatingSetter);
    }
    let getter_name = name.starts_with("get") || name.starts_with("is");
    if !getter_name || !getter_signature {
        return Err(AccessorRejection::OpaqueSignature);
    }
    // The field is the annotation `value` when present (the scanner then
    // reports it as `target_method`, distinct from the handler name),
    // otherwise Mixin's own name-based inference applies.
    let fields = if site.target_method != site.handler_name {
        vec![site.target_method.clone()]
    } else {
        let candidates = infer_accessor_field_names(name);
        if candidates.is_empty() {
            return Err(AccessorRejection::OpaqueSignature);
        }
        candidates
    };
    let class = normalize_class(&site.target_class);
    let row = SAFE_ACCESSOR_FIELDS
        .iter()
        .find(|r| {
            r.classes.contains(&class.as_str())
                && fields.iter().any(|f| r.fields.contains(&f.as_str()))
        })
        .ok_or(AccessorRejection::UnknownField)?;
    Ok(LiftedAccessorBinding {
        site: site.clone(),
        field: row.canonical.to_string(),
        value_kind: row.kind,
        tier: crate::fallback::ExecutionTier::UniversalNative,
    })
}

/// Lift every `@Accessor` site in `sites` into a deterministic
/// [`LiftedAccessorPlan`]. Non-`@Accessor` sites are ignored here — they
/// remain [`lift_mixin_sites`]' job; the two surfaces compose in the
/// adaptation pipeline.
pub fn lift_accessor_sites(sites: &[MixinSite]) -> LiftedAccessorPlan {
    let mut plan = LiftedAccessorPlan::default();
    for site in sites {
        if site.annotation != MixinAnnotationKind::Accessor {
            continue;
        }
        match lift_accessor_site(site) {
            Ok(binding) => plan.bindings.push(binding),
            Err(reason) => plan.rejected.push((site.clone(), reason)),
        }
    }
    plan
}

// ---------------------------------------------------------------------------
// Safe read-only `@Invoker` lifting
// ---------------------------------------------------------------------------

/// Why one `@Invoker` site cannot lift natively — the structured reason
/// the shim plan and the adaptation report carry so the rejection is
/// never a silent drop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvokerRejection {
    /// The site is not an `@Invoker` method at all.
    NotAnInvoker,
    /// `<init>`/`<clinit>` — constructors never lift natively; they
    /// allocate and initialize vanilla objects, never a pure query.
    ConstructorTarget,
    /// A known mutating vanilla method — state changes never lift onto a
    /// native read-only plan.
    MutatingTarget,
    /// No `value` element and the handler name gives no usable target
    /// method name (even after `<prefix>$` and verb-prefix stripping).
    OpaqueSignature,
    /// `(target class, method)` is outside the verified pure/read-only
    /// query table — unknown methods stay unliftable.
    UnknownMethod,
}

impl InvokerRejection {
    /// Stable operator-facing reason.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotAnInvoker => "not an @Invoker site",
            Self::ConstructorTarget => {
                "@Invoker targets a constructor (<init>/<clinit>) — constructors never lift natively"
            }
            Self::MutatingTarget => {
                "@Invoker targets a mutating vanilla method — state changes never lift natively"
            }
            Self::OpaqueSignature => {
                "handler gives no usable @Invoker target method name"
            }
            Self::UnknownMethod => {
                "method is outside the verified pure/read-only query table"
            }
        }
    }
}

impl fmt::Display for InvokerRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One `@Invoker` site proven to call a verified pure/read-only vanilla
/// query method — the call itself lowers onto a native host query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiftedInvokerBinding {
    /// The invoker site this binding covers.
    pub site: MixinSite,
    /// Canonical `Class#method` display (`BlockBehaviour#getShape`).
    pub method: String,
    /// Execution tier the binding satisfies — a pure native method call.
    pub tier: crate::fallback::ExecutionTier,
}

/// The deterministic plan [`lift_invoker_sites`] produces, mirroring
/// [`LiftedAccessorPlan`]: lifted read-only call bindings plus every
/// rejected site with its structured reason.
#[derive(Clone, Debug, Default)]
pub struct LiftedInvokerPlan {
    /// Proven read-only query-call bindings, in site order.
    pub bindings: Vec<LiftedInvokerBinding>,
    /// Sites that stay unliftable, each with its structured reason.
    pub rejected: Vec<(MixinSite, InvokerRejection)>,
}

impl LiftedInvokerPlan {
    /// `true` when every presented `@Invoker` site lifted.
    pub fn is_fully_lifted(&self) -> bool {
        self.rejected.is_empty()
    }

    /// The execution tier the invoker surface satisfies: a fully lifted
    /// non-empty plan needs no JVM (`UniversalNative`); anything rejected
    /// forces `RequiresFallback`.
    pub fn tier(&self) -> crate::fallback::ExecutionTier {
        if self.rejected.is_empty() && !self.bindings.is_empty() {
            crate::fallback::ExecutionTier::UniversalNative
        } else {
            crate::fallback::ExecutionTier::RequiresFallback
        }
    }
}

/// One verified pure/read-only vanilla query method an `@Invoker` may
/// lift onto — (normalized class names, accepted method names, canonical
/// `Class#method` display). Names are factual mapping data only.
struct SafeInvokerMethod {
    classes: &'static [&'static str],
    methods: &'static [&'static str],
    canonical: &'static str,
}

/// The verified pure/read-only query table. Every row names a vanilla
/// method that only reads state and returns a value — it allocates no
/// object graph, mutates no world/entity state, and schedules no work.
/// Mojang names, Fabric Intermediary (`class_NNNN`/`method_NNNN`), and
/// Yarn named aliases are all accepted for the same canonical method.
/// Anything mutating (`spawnItemParticles`), a constructor (`<init>`),
/// or not listed here fails closed.
const SAFE_INVOKER_METHODS: &[SafeInvokerMethod] = &[
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/level/block/state/BlockBehaviour",
            "net/minecraft/world/level/block/state/BlockBehaviour$BlockStateBase",
            "net/minecraft/class_4970",
            "net/minecraft/class_4970$class_4971",
        ],
        methods: &["getShape", "getOutlineShape", "method_9530"],
        canonical: "BlockBehaviour#getShape",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/level/block/CropBlock",
            "net/minecraft/class_2302",
        ],
        methods: &["getAgeProperty", "method_9824"],
        canonical: "CropBlock#getAgeProperty",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/decoration/ItemFrame",
            "net/minecraft/class_1533",
        ],
        methods: &[
            "getFrameItemStack",
            "getFramedItemStack",
            "getHeldItemStack",
            "method_6940",
        ],
        canonical: "ItemFrame#getFrameItemStack",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/item/alchemy/PotionBrewing",
            "net/minecraft/class_1845",
        ],
        methods: &["isContainer", "isItemRecipeIngredient", "method_8079"],
        canonical: "PotionBrewing#isContainer",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/item/context/UseOnContext",
            "net/minecraft/class_1838",
        ],
        methods: &["getHitResult", "method_30344"],
        canonical: "UseOnContext#getHitResult",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/data/loot/BlockLootSubProvider",
            "net/minecraft/class_7788",
        ],
        methods: &["hasSilkTouch", "createSilkTouchCondition", "method_60390"],
        canonical: "BlockLootSubProvider#hasSilkTouch",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/level/block/DispenserBlock",
            "net/minecraft/class_2315",
        ],
        methods: &["getDispenseMethod", "getBehaviorForItem", "method_10011"],
        canonical: "DispenserBlock#getDispenseMethod",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/level/material/FlowingFluid",
            "net/minecraft/class_3609",
        ],
        methods: &["getNewLiquid", "getUpdatedState", "method_15727"],
        canonical: "FlowingFluid#getNewLiquid",
    },
];

/// Vanilla methods a mod may write an `@Invoker` for that are *known*
/// mutators or lifecycle/allocating calls — named here only so the
/// rejection diagnostic can say `MutatingTarget` instead of the generic
/// `UnknownMethod`. The fail-closed outcome is identical either way; an
/// unlisted mutator simply reports `UnknownMethod`.
const KNOWN_MUTATING_INVOKER_NAMES: &[&str] = &[
    "spawnItemParticles",
    "discard",
    "die",
    "kill",
    "hurt",
    "heal",
    "moveTo",
    "setPos",
    "teleport",
    "teleportTo",
    "setDeltaMovement",
    "push",
    "setRot",
    "setYRot",
    "setXRot",
    "setOnGround",
    "setAirSupply",
    "setTicksFrozen",
    "setSecondsOnFire",
    "igniteForSeconds",
    "extinguishFire",
    "setInvisible",
    "setSilent",
    "setNoGravity",
    "setInvulnerable",
    "setGlowingTag",
    "setCustomName",
    "startRiding",
    "stopRiding",
    "dismount",
    "ejectPassengers",
    "setBaby",
    "setAggressive",
    "setTarget",
    "tame",
    "setSitting",
    "setItemSlot",
    "setItemInHand",
    "removeAllEffects",
    "addEffect",
    "setFuel",
    "setPlacedBy",
    "setBlock",
    "spawnAnim",
    "broadcastDamageEvent",
];

/// `true` for method names that are mutating by construction: the `set*`
/// convention every field writer follows, plus [`KNOWN_MUTATING_INVOKER_NAMES`].
fn is_known_mutating_invoker_name(method: &str) -> bool {
    if method
        .strip_prefix("set")
        .is_some_and(|rest| rest.chars().next().is_some_and(char::is_uppercase))
    {
        return true;
    }
    KNOWN_MUTATING_INVOKER_NAMES.contains(&method)
}

/// Mixin's own `@Invoker` target-name inference when the annotation has
/// no `value`: strip the `<prefix>$` namespace, then the leading invoker
/// verb (`call`, `invoke`, `new`, `create`, `spawn`, `make` followed by
/// an uppercase letter) and lowercase the first remaining character —
/// `callGetShape` → `getShape`. A handler that is already a plain name
/// (`getShape`) is its own target name.
fn infer_invoker_target_name(handler_name: &str) -> Option<String> {
    let name = strip_mixin_member_prefix(handler_name);
    for verb in ["call", "invoke", "new", "create", "spawn", "make"] {
        if let Some(rest) = name.strip_prefix(verb) {
            let mut chars = rest.chars();
            if let Some(first) = chars.next() {
                if first.is_uppercase() {
                    return Some(first.to_lowercase().chain(chars).collect());
                }
            }
        }
    }
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// Classify one `@Invoker` site: the resolved target method (explicit
/// `value`, else the handler's inferred name) is checked against the
/// verified pure/read-only table after `<init>`/mutating fail-closed
/// gates. Constructor, mutating, opaque, and unknown targets all fail
/// closed with their [`InvokerRejection`].
fn lift_invoker_site(
    site: &MixinSite,
    mappings: &TinyV2MappingTable,
) -> Result<LiftedInvokerBinding, InvokerRejection> {
    if site.annotation != MixinAnnotationKind::Invoker {
        return Err(InvokerRejection::NotAnInvoker);
    }
    // The `@Invoker` `value` names the target method (the scanner then
    // reports it as `target_method`); without one, Mixin infers the
    // target name from the handler's own name.
    let target_method = if site.target_method != site.handler_name {
        site.target_method.clone()
    } else {
        match infer_invoker_target_name(site.handler_name.as_str()) {
            Some(name) => name,
            None => return Err(InvokerRejection::OpaqueSignature),
        }
    };
    if target_method == "<init>" || target_method == "<clinit>" {
        return Err(InvokerRejection::ConstructorTarget);
    }
    if is_known_mutating_invoker_name(&target_method) {
        return Err(InvokerRejection::MutatingTarget);
    }
    let (canonical_class, canonical_method) =
        mappings.canonical_target(&site.target_class, &target_method);
    let class = normalize_class(canonical_class.as_ref());
    let row = SAFE_INVOKER_METHODS
        .iter()
        .find(|r| {
            r.classes.contains(&class.as_str()) && r.methods.contains(&canonical_method)
        })
        .ok_or(InvokerRejection::UnknownMethod)?;
    Ok(LiftedInvokerBinding {
        site: site.clone(),
        method: row.canonical.to_string(),
        tier: crate::fallback::ExecutionTier::UniversalNative,
    })
}

/// Lift every `@Invoker` site in `sites` into a deterministic
/// [`LiftedInvokerPlan`] using the built-in canonical hook anchors.
/// Non-`@Invoker` sites are ignored — they remain
/// [`lift_mixin_sites`]/[`lift_accessor_sites`]' job.
pub fn lift_invoker_sites(sites: &[MixinSite]) -> LiftedInvokerPlan {
    lift_invoker_sites_with_mappings(sites, &TinyV2MappingTable::default())
}

/// [`lift_invoker_sites`] with an explicit Intermediary→canonical mapping
/// table merged in (e.g. a `*.tiny` document found inside the mod JAR).
/// The table only *renames* lookup keys — the fail-closed
/// `SAFE_INVOKER_METHODS` table still decides every outcome.
pub fn lift_invoker_sites_with_mappings(
    sites: &[MixinSite],
    mappings: &TinyV2MappingTable,
) -> LiftedInvokerPlan {
    let mut plan = LiftedInvokerPlan::default();
    for site in sites {
        if site.annotation != MixinAnnotationKind::Invoker {
            continue;
        }
        match lift_invoker_site(site, mappings) {
            Ok(binding) => plan.bindings.push(binding),
            Err(reason) => plan.rejected.push((site.clone(), reason)),
        }
    }
    plan
}

// ---------------------------------------------------------------------------
// Legacy datafix-only mixin targets
// ---------------------------------------------------------------------------

/// Where a mixin `target_class` executes relative to live 1.21.1
/// gameplay, for lift gating.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MixinTargetScope {
    /// A normal live-gameplay vanilla class — standard lift rules apply.
    LiveGameplay,
    /// A `net/minecraft/util/datafix/*` (yarn `net/minecraft/datafixer/*`)
    /// class. These run exclusively inside DataFixerUpper migrations when
    /// a pre-1.21.1 saved world is upgraded — never during live 1.21.1
    /// gameplay — so a mixin on one is recorded as
    /// `legacy_datafix_skipped`, not a Tier-3 blocker.
    LegacyDataFixOnly,
    /// A `net/minecraft/gametest/*` (yarn `net/minecraft/test/*`) class —
    /// the GameTest harness that only executes when a test run is
    /// explicitly invoked, never during live gameplay. A mixin on one is
    /// recorded as `gametest_skipped`, not a Tier-3 blocker.
    GameTestOnly,
}

/// Class-name prefixes (normalized internal form) whose members only run
/// during legacy save upgrades: the Mojmap `net/minecraft/util/datafix/`
/// tree and the identical yarn `net/minecraft/datafixer/` tree.
const LEGACY_DATAFIX_PREFIXES: &[&str] = &[
    "net/minecraft/util/datafix/",
    "net/minecraft/datafixer/",
];

/// Class-name prefixes (normalized internal form) whose members only run
/// inside the GameTest harness: the Mojmap `net/minecraft/gametest/`
/// tree and the identical yarn `net/minecraft/test/` tree.
const GAME_TEST_PREFIXES: &[&str] = &["net/minecraft/gametest/", "net/minecraft/test/"];

/// `true` when `target_class` names a legacy datafix-only class in any
/// accepted spelling (dot, slash, `L...;`, or canonical yarn name).
pub fn is_legacy_datafix_target(target_class: &str) -> bool {
    let class = normalize_class(target_class);
    LEGACY_DATAFIX_PREFIXES
        .iter()
        .any(|prefix| class.starts_with(prefix))
}

/// `true` when `target_class` names a GameTest-harness-only class in any
/// accepted spelling (dot, slash, `L...;`, or canonical yarn name).
pub fn is_gametest_target(target_class: &str) -> bool {
    let class = normalize_class(target_class);
    GAME_TEST_PREFIXES
        .iter()
        .any(|prefix| class.starts_with(prefix))
}

/// Classify a mixin `target_class` as [`MixinTargetScope::LiveGameplay`],
/// [`MixinTargetScope::LegacyDataFixOnly`], or
/// [`MixinTargetScope::GameTestOnly`]. Fail-closed by construction:
/// anything outside the verified prefixes — including unrecognized
/// names — is `LiveGameplay`.
pub fn classify_mixin_target(target_class: &str) -> MixinTargetScope {
    if is_legacy_datafix_target(target_class) {
        MixinTargetScope::LegacyDataFixOnly
    } else if is_gametest_target(target_class) {
        MixinTargetScope::GameTestOnly
    } else {
        MixinTargetScope::LiveGameplay
    }
}

// ---------------------------------------------------------------------------
// Pure client-cosmetic mixin targets
// ---------------------------------------------------------------------------

/// One strictly client-visual-only vanilla method a dedicated server
/// scan may skip with telemetry: (normalized class names, accepted
/// method names). Names are factual mapping data only.
struct ClientCosmeticTarget {
    classes: &'static [&'static str],
    methods: &'static [&'static str],
}

/// The verified client-visual-only target table. Every row names a
/// vanilla method whose only effect is client rendering — armor-trim
/// sprite path resolution and item eat/drink particle/sound effects —
/// so a mixin on one can never alter server gameplay. Anything outside
/// the table stays live gameplay (fail closed).
const CLIENT_COSMETIC_TARGETS: &[ClientCosmeticTarget] = &[
    // Armor trim sprite path resolution — only consulted by the client
    // renderer when drawing trimmed armor models (yarn `ArmorTrim`
    // `method_57411`/`method_57413`, the two texture-path methods).
    ClientCosmeticTarget {
        classes: &[
            "net/minecraft/world/item/armortrim/ArmorTrim",
            "net/minecraft/item/trim/ArmorTrim",
            "net/minecraft/class_8053",
        ],
        methods: &[
            "innerTexture",
            "outerTexture",
            "method_57411",
            "method_57413",
        ],
    },
    // Item eating/drinking particles and sounds — the entity produces
    // them only on the client (yarn `shouldSpawnConsumptionEffects`
    // method_22382, `spawnConsumptionEffects` method_6098,
    // `spawnItemParticles` method_6037).
    ClientCosmeticTarget {
        classes: &[
            "net/minecraft/world/entity/LivingEntity",
            "net/minecraft/class_1309",
        ],
        methods: &[
            "shouldTriggerItemUseEffects",
            "triggerItemUseEffects",
            "spawnItemParticles",
            "shouldSpawnConsumptionEffects",
            "spawnConsumptionEffects",
            "method_22382",
            "method_6098",
            "method_6037",
            "shouldTriggerItemUseEffects()Z",
            "triggerItemUseEffects(Lnet/minecraft/world/item/ItemStack;I)V",
            "spawnItemParticles(Lnet/minecraft/world/item/ItemStack;I)V",
        ],
    },
];

/// `true` when `(target_class, target_method)` names a verified
/// client-visual-only vanilla method in any accepted spelling — a
/// dedicated server never runs it, so a server-side mixin scan records
/// the site as `client_cosmetic_skipped` instead of a Tier-3 blocker.
/// Fail-closed: anything outside the table is live gameplay.
pub fn is_client_cosmetic_target(target_class: &str, target_method: &str) -> bool {
    let class = normalize_class(target_class);
    let method = target_method.trim();
    CLIENT_COSMETIC_TARGETS
        .iter()
        .any(|t| t.classes.contains(&class.as_str()) && t.methods.contains(&method))
}

impl MixinLiftVerdict {
    /// One-line operator/diagnostic summary, e.g.
    /// `fully liftable: 2 site(s) bound (test.Mixin -> net/minecraft/.../LivingEntity#hurt @Inject @At(HEAD) => EntityDamagePre)` or
    /// `lifted 1 site(s); 1 unliftable: bad.Mixin -> ... (UnsupportedAnnotation)`.
    pub fn format_lift_summary(&self) -> String {
        match self {
            MixinLiftVerdict::FullyLiftable(bindings) => {
                if bindings.is_empty() {
                    return "fully liftable: 0 sites".to_string();
                }
                let bound: Vec<String> = bindings
                    .iter()
                    .map(|b| format!("{} => {}", describe_site(&b.site), b.hook))
                    .collect();
                format!(
                    "fully liftable: {} site(s) bound ({})",
                    bindings.len(),
                    bound.join(", ")
                )
            }
            MixinLiftVerdict::RequiresFallback { lifted, unliftable } => {
                let rejected: Vec<String> = unliftable
                    .iter()
                    .map(|(site, reason)| format!("{} ({})", describe_site(site), reason))
                    .collect();
                format!(
                    "lifted {} site(s); {} unliftable: {}",
                    lifted.len(),
                    unliftable.len(),
                    rejected.join(", ")
                )
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Static entity AI / attribute extraction
// ---------------------------------------------------------------------------

use crate::bytecode_subset_vm::{
    is_forbidden_host_class, parse_class_methods, Ldc2Const, LdcConst, ParsedClassMethods,
    ParsedMethod, VmError,
};

/// Which vanilla goal selector an `addGoal` call targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoalSelectorKind {
    /// The ordinary goal selector (`Mob.goalSelector`).
    Goal,
    /// The target selector (`Mob.targetSelector`).
    Target,
    /// The selector was not resolvable from the bytecode — the spec is then
    /// reported not fully declarative.
    Unknown,
}

impl GoalSelectorKind {
    /// Stable operator-facing name.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Goal => "goalSelector",
            Self::Target => "targetSelector",
            Self::Unknown => "unknownSelector",
        }
    }
}

/// Field names that name the two vanilla goal selectors. Factual mapping
/// data only (the `Mob` fields mods write in `registerGoals`).
const GOAL_SELECTOR_FIELDS: &[(&str, GoalSelectorKind)] = &[
    ("goalSelector", GoalSelectorKind::Goal),
    ("targetSelector", GoalSelectorKind::Target),
];

/// The vanilla AI tick entry points an entity subclass overrides. A class
/// that declares one of these with a `()V` signature has behaviour beyond
/// the declarative goal table, which matters when deciding whether the
/// extracted spec is complete.
const AI_TICK_METHODS: &[&str] = &[
    "tick",
    "aiStep",
    "mobTick",
    "serverAiStep",
    "customServerAiStep",
];

/// One `(attribute, base value)` pair an entity registers in
/// `createAttributes`/`createMobAttributes`.
///
/// `attribute_name` is the `Attributes` field name the bytecode reads
/// (`MAX_HEALTH`); the registry id behind the holder is not statically
/// recoverable from one class file, so no id is invented here.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractedEntityAttribute {
    pub attribute_name: String,
    pub base_value: f64,
}

/// One `addGoal(priority, new GoalClass())` entry.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractedGoalEntry {
    pub selector: GoalSelectorKind,
    pub priority: i32,
    pub goal_class: String,
}

/// A declarative entity AI description extracted from one entity
/// subclass's bytecode — no JVM, no reflection, no guessed defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractedEntityAiSpec {
    /// Internal name of the analysed class.
    pub class_name: String,
    /// Internal name of its direct superclass (empty for `java/lang/Object`).
    pub super_class: String,
    /// Attribute registrations, in bytecode order.
    pub attributes: Vec<ExtractedEntityAttribute>,
    /// Goal registrations, in bytecode order.
    pub goals: Vec<ExtractedGoalEntry>,
    /// The class declares one of the vanilla AI tick entry points
    /// ([`AI_TICK_METHODS`]) itself, so its behaviour is not only the goal
    /// table.
    pub has_custom_tick_override: bool,
    /// `true` when every goal/attribute in the analysed methods was
    /// resolved and no opaque construct appeared (reflective/native call,
    /// `invokedynamic`, array allocation, or an unresolved constant).
    pub fully_declarative: bool,
}

/// Byte width of the JVMS §6.5 instruction at `pc`, or `None` when the
/// code array is truncated or the byte is not a defined opcode.
fn jvms_insn_width(code: &[u8], pc: usize) -> Option<usize> {
    let opcode = *code.get(pc)?;
    let width = match opcode {
        0x00..=0xc9 => match opcode {
            // bipush
            0x10 => 2,
            // ldc, iload..aload, istore..astore, ret, newarray
            0x12 | 0x15..=0x19 | 0x36..=0x3a | 0xa9 | 0xbc => 2,
            // sipush, ldc_w, ldc2_w, iinc, if*, goto/jsr, getstatic..invokestatic,
            // new, anewarray, checkcast, instanceof, ifnull/ifnonnull
            0x11 | 0x13 | 0x14 | 0x84 | 0x99..=0xa8 | 0xb2..=0xb8 | 0xbb | 0xbd | 0xc0 | 0xc1
            | 0xc6 | 0xc7 => 3,
            // multianewarray
            0xc5 => 4,
            // invokeinterface, invokedynamic, goto_w, jsr_w
            0xb9 | 0xba | 0xc8 | 0xc9 => 5,
            // wide: `wide iinc` is six bytes, every other `wide` four
            0xc4 => {
                if *code.get(pc + 1)? == 0x84 {
                    6
                } else {
                    4
                }
            }
            // tableswitch: alignment padding + default/low/high + jump table
            0xaa => {
                let mut at = pc + 1;
                while !at.is_multiple_of(4) {
                    code.get(at)?;
                    at += 1;
                }
                let header = code.get(at..at + 12)?;
                let low = i32::from_be_bytes([header[4], header[5], header[6], header[7]]);
                let high = i32::from_be_bytes([header[8], header[9], header[10], header[11]]);
                if high < low {
                    return None;
                }
                let count = i64::from(high) - i64::from(low) + 1;
                if !(0..=65_536).contains(&count) {
                    return None;
                }
                at - pc + 12 + (count as usize) * 4
            }
            // lookupswitch: alignment padding + default + npairs + pairs
            0xab => {
                let mut at = pc + 1;
                while !at.is_multiple_of(4) {
                    code.get(at)?;
                    at += 1;
                }
                let header = code.get(at..at + 8)?;
                let pairs = i32::from_be_bytes([header[4], header[5], header[6], header[7]]);
                if !(0..=65_536).contains(&pairs) {
                    return None;
                }
                at - pc + 8 + (pairs as usize) * 8
            }
            _ => 1,
        },
        _ => return None,
    };
    if pc.checked_add(width)? > code.len() {
        return None;
    }
    Some(width)
}

fn read_u2(code: &[u8], at: usize) -> Option<u16> {
    let bytes = code.get(at..at + 2)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

/// Mutable scan state for one entity class.
#[derive(Default)]
struct AiScan {
    last_int: Option<i32>,
    last_double: Option<f64>,
    last_new_class: Option<String>,
    /// The integer pushed immediately before `new` — the `addGoal`
    /// priority, snapshotted so a constructor argument cannot overwrite it.
    pending_priority: Option<i32>,
    last_selector: Option<GoalSelectorKind>,
    last_field: Option<String>,
    goals: Vec<ExtractedGoalEntry>,
    attributes: Vec<ExtractedEntityAttribute>,
    opaque: bool,
}

impl AiScan {
    fn selector(&mut self) -> GoalSelectorKind {
        self.last_selector.take().unwrap_or(GoalSelectorKind::Unknown)
    }
}

/// Scan one method body for goal/attribute registration patterns.
fn scan_ai_method(
    class: &ParsedClassMethods,
    method: &ParsedMethod,
    scan: &mut AiScan,
) -> Result<(), VmError> {
    let code = method.code.as_slice();
    let mut pc = 0usize;
    while pc < code.len() {
        let Some(width) = jvms_insn_width(code, pc) else {
            // A truncated or undefined opcode means the body is not fully
            // understood — record it instead of guessing past it.
            scan.opaque = true;
            return Ok(());
        };
        let opcode = code[pc];
        match opcode {
            // iconst_m1..iconst_5
            0x02..=0x08 => scan.last_int = Some(i32::from(opcode) - 3),
            0x10 => {
                if let Some(byte) = code.get(pc + 1) {
                    scan.last_int = Some(i32::from(*byte as i8));
                }
            }
            0x11 => {
                if let Some(value) = read_u2(code, pc + 1) {
                    scan.last_int = Some(i32::from(value as i16));
                }
            }
            0x12 | 0x13 => {
                let index = if opcode == 0x12 {
                    code.get(pc + 1).map(|byte| u16::from(*byte))
                } else {
                    read_u2(code, pc + 1)
                };
                match index.map(|index| class.resolve_ldc_constant(index)) {
                    Some(Ok(LdcConst::Int(value))) => scan.last_int = Some(value),
                    Some(Ok(LdcConst::Float(value))) => {
                        scan.last_double = Some(f64::from(value));
                    }
                    Some(Ok(LdcConst::Str(_))) => {}
                    _ => scan.opaque = true,
                }
            }
            0x14 => match read_u2(code, pc + 1).map(|index| class.resolve_ldc2_constant(index)) {
                Some(Ok(Ldc2Const::Double(value))) => scan.last_double = Some(value),
                // A `long` base value is not a valid attribute amount.
                Some(Ok(Ldc2Const::Long(_))) => scan.opaque = true,
                _ => scan.opaque = true,
            },
            0xbb => match read_u2(code, pc + 1).map(|index| class.resolve_class_name(index)) {
                Some(Ok(name)) => {
                    scan.last_new_class = Some(name);
                    // `addGoal(priority, new Goal(...))`: the priority is the
                    // last integer pushed before `new`, so snapshot it now.
                    scan.pending_priority = scan.last_int.take();
                }
                _ => scan.opaque = true,
            },
            0xb2..=0xb5 => {
                match read_u2(code, pc + 1).map(|index| class.resolve_field_reference(index)) {
                    Some(Ok((_owner, name, _descriptor))) => {
                        if opcode == 0xb4 || opcode == 0xb5 {
                            // A goal selector is an instance field read.
                            if let Some((_, selector)) =
                                GOAL_SELECTOR_FIELDS.iter().find(|(field, _)| *field == name)
                            {
                                scan.last_selector = Some(*selector);
                            }
                        } else {
                            // An attribute holder is a static field read.
                            scan.last_field = Some(name);
                        }
                    }
                    _ => scan.opaque = true,
                }
            }
            0xb6..=0xb9 => {
                match read_u2(code, pc + 1).map(|index| class.resolve_method_reference(index)) {
                    Some(Ok((owner, name, descriptor))) => {
                        if name == "addGoal" {
                            match (scan.last_new_class.take(), scan.pending_priority.take()) {
                                (Some(goal_class), Some(priority)) => {
                                    let selector = scan.selector();
                                    if selector == GoalSelectorKind::Unknown {
                                        // The selector could not be proven, so
                                        // the goal table is not fully
                                        // declarative — record, do not guess.
                                        scan.opaque = true;
                                    }
                                    scan.goals.push(ExtractedGoalEntry {
                                        selector,
                                        priority,
                                        goal_class,
                                    });
                                }
                                _ => scan.opaque = true,
                            }
                        } else if name == "add"
                            && descriptor.contains("D)")
                            && owner.contains("AttributeSupplier")
                        {
                            match (scan.last_field.take(), scan.last_double.take()) {
                                (Some(attribute_name), Some(base_value)) => {
                                    scan
                                        .attributes
                                        .push(ExtractedEntityAttribute {
                                            attribute_name,
                                            base_value,
                                        });
                                }
                                _ => scan.opaque = true,
                            }
                        } else if name == "<init>" {
                            // Constructors are part of a declarative goal
                            // table (`new FloatGoal(this)`).
                        } else if is_forbidden_host_class(&owner) {
                            // Reflective/native call — never declarative.
                            scan.opaque = true;
                        }
                    }
                    _ => scan.opaque = true,
                }
            }
            0xba => scan.opaque = true,
            0xbc | 0xbd | 0xc5 => scan.opaque = true,
            _ => {}
        }
        pc += width;
    }
    Ok(())
}

/// Extract a declarative AI spec from one entity subclass `.class` file.
///
/// The extractor is a clean-room JVMS §4/§6 reader: it parses the constant
/// pool and the `Code` bytes of `registerGoals`, `createAttributes`, and
/// `createMobAttributes`, then records
///
/// * every `addGoal(priority, new GoalClass(...))` as
///   [`ExtractedGoalEntry`] (selector taken from the `goalSelector`/
///   `targetSelector` field read that precedes it),
/// * every `add(Attributes.X, value)` on an `AttributeSupplier` builder as
///   [`ExtractedEntityAttribute`],
/// * whether the class declares its own AI tick override.
///
/// Nothing is guessed: an unresolvable goal construction, an
/// `invokedynamic`, an array allocation, or a call into a forbidden
/// (reflective/native/IO) class marks the spec
/// `fully_declarative = false` instead of dropping the fact silently.
pub fn extract_entity_ai_spec(bytes: &[u8]) -> Result<ExtractedEntityAiSpec, VmError> {
    let class = parse_class_methods(bytes)?;
    let mut scan = AiScan::default();
    for method in &class.methods {
        if method.name == "registerGoals"
            || method.name == "createAttributes"
            || method.name == "createMobAttributes"
        {
            scan_ai_method(&class, method, &mut scan)?;
        }
    }
    let has_custom_tick_override = class.methods.iter().any(|method| {
        AI_TICK_METHODS.contains(&method.name.as_str())
            && method.descriptor == "()V"
            && method.access_flags & 0x0008 == 0
    });
    Ok(ExtractedEntityAiSpec {
        class_name: class.class_name.clone(),
        super_class: class.super_class.clone(),
        attributes: scan.attributes,
        goals: scan.goals,
        has_custom_tick_override,
        fully_declarative: !scan.opaque,
    })
}

// ---------------------------------------------------------------------------
// Tier-2 (`BoundedJvmShim`) static lifting for simple `@Accessor` (read/write)
// and simple forwarding `@Invoker` sites — strictly fail-closed to Tier 3.
// ---------------------------------------------------------------------------

/// Direction of a Tier-2 statically lifted `@Accessor` binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessorAccessKind {
    /// Simple field read (`get*`/`is*`, `()T`).
    Read,
    /// Simple field write (`set*`, `(T)V`).
    Write,
}

impl AccessorAccessKind {
    /// Stable operator-facing name.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }
}

impl fmt::Display for AccessorAccessKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Result of statically verifying one member handler's JVM bytecode for Tier-2
/// proxy safety.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberBytecodeVerdict {
    /// Abstract Mixin interface method (empty `Code`) or straight-line simple
    /// field read/write / method forward with no forbidden host references.
    SimpleProxy,
    /// Handler contains an unsupported opcode (control flow, `invokedynamic`,
    /// allocation, exception throw, monitor, or truncated/undefined bytecode).
    UnsupportedOpcode(u8),
    /// Handler references a forbidden host class (reflection, IO, native, etc.).
    ForbiddenHostReference,
    /// Class bytes could not be parsed or the requested method was not found.
    MalformedClass,
}

/// Structured fail-closed rejection reason keeping a member site at Tier 3
/// (`RequiresFallback`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier2MemberRejection {
    /// Site is neither `@Accessor` nor `@Invoker`.
    UnsupportedAnnotation,
    /// Handler captures local variables — complex capture stays Tier 3.
    CapturesLocals,
    /// Handler bytecode contains unsupported opcodes or forbidden references.
    UnsupportedBytecode,
    /// Target class is a forbidden host class (reflection/IO/native/etc.).
    ForbiddenHostClass,
    /// `@Invoker` targets a constructor (`<init>`/`<clinit>`).
    ConstructorTarget,
    /// Handler name or JVM descriptor is not a provably simple field
    /// read/write or simple method forward.
    OpaqueSignature,
    /// Attempted write (`set*`) to a read-only/constant allowlisted field.
    ReadOnlyFieldWrite,
    /// `(target class, field)` is outside the verified Tier-2 field tables.
    UnknownField,
    /// `(target class, method)` is outside the verified Tier-2 forward tables.
    UnknownMethod,
}

impl Tier2MemberRejection {
    /// Stable operator-facing reason.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::UnsupportedAnnotation => "not an @Accessor or @Invoker site",
            Self::CapturesLocals => "handler captures locals — complex capture stays Tier 3",
            Self::UnsupportedBytecode => {
                "handler bytecode contains unsupported opcodes or forbidden references — stays Tier 3"
            }
            Self::ForbiddenHostClass => "target class is a forbidden host class — stays Tier 3",
            Self::ConstructorTarget => {
                "@Invoker targets a constructor (<init>/<clinit>) — stays Tier 3"
            }
            Self::OpaqueSignature => {
                "handler signature is not a provably simple field read/write or method forward"
            }
            Self::ReadOnlyFieldWrite => {
                "@Accessor write targets a read-only or constant field — stays Tier 3"
            }
            Self::UnknownField => "field is outside the verified Tier-2 accessor table",
            Self::UnknownMethod => "method is outside the verified Tier-2 invoker forward table",
        }
    }
}

impl fmt::Display for Tier2MemberRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One simple read or write `@Accessor` site statically lifted to Tier 2
/// (`BoundedJvmShim`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiftedTier2AccessorBinding {
    pub site: MixinSite,
    /// Canonical `Class#field` display (`Entity#yRot`).
    pub field: String,
    pub access: AccessorAccessKind,
    pub value_kind: AccessorValueKind,
    pub tier: crate::fallback::ExecutionTier,
}

/// One simple forwarding `@Invoker` site statically lifted to Tier 2
/// (`BoundedJvmShim`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiftedTier2InvokerBinding {
    pub site: MixinSite,
    /// Canonical `Class#method` display (`Entity#setRot`).
    pub method: String,
    /// `true` when the target also belongs to the pure read-only query table.
    pub is_read_only: bool,
    pub tier: crate::fallback::ExecutionTier,
}

/// Deterministic Tier-2 lifting plan for `@Accessor` (read/write) and
/// `@Invoker` (simple method forward) sites. Strictly fail-closed: any single
/// rejected site keeps [`Self::tier`] at `RequiresFallback` (Tier 3).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiftedTier2MemberPlan {
    pub accessors: Vec<LiftedTier2AccessorBinding>,
    pub invokers: Vec<LiftedTier2InvokerBinding>,
    pub rejected: Vec<(MixinSite, Tier2MemberRejection)>,
}

impl LiftedTier2MemberPlan {
    /// `true` when every presented `@Accessor`/`@Invoker` site lifted cleanly.
    pub fn is_fully_lifted(&self) -> bool {
        self.rejected.is_empty()
    }

    /// Execution tier satisfied by this member surface: `BoundedJvmShim`
    /// (Tier 2) when every site lifted and at least one binding was produced,
    /// otherwise `RequiresFallback` (Tier 3).
    pub fn tier(&self) -> crate::fallback::ExecutionTier {
        if self.rejected.is_empty() && (!self.accessors.is_empty() || !self.invokers.is_empty()) {
            crate::fallback::ExecutionTier::BoundedJvmShim
        } else {
            crate::fallback::ExecutionTier::RequiresFallback
        }
    }
}

/// Plain mutable stored vanilla fields that may lift as Tier-2 `@Accessor`
/// writes (`set*`, `(T)V`) under `BoundedJvmShim`. Constant, registry-internal,
/// and owner-identity fields deliberately stay absent so writes to them fail
/// closed as [`Tier2MemberRejection::ReadOnlyFieldWrite`].
const SAFE_WRITABLE_ACCESSOR_FIELDS: &[SafeAccessorField] = &[
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        fields: &["yRot"],
        canonical: "Entity#yRot",
        kind: AccessorValueKind::Float,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        fields: &["xRot"],
        canonical: "Entity#xRot",
        kind: AccessorValueKind::Float,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        fields: &["onGround"],
        canonical: "Entity#onGround",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/entity/LivingEntity",
            "net/minecraft/class_1309",
        ],
        fields: &["health"],
        canonical: "LivingEntity#health",
        kind: AccessorValueKind::Float,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/item/ItemStack",
            "net/minecraft/class_1799",
        ],
        fields: &["count"],
        canonical: "ItemStack#count",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/inventory/Slot",
            "net/minecraft/class_1735",
        ],
        fields: &["x"],
        canonical: "Slot#x",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/inventory/Slot",
            "net/minecraft/class_1735",
        ],
        fields: &["y"],
        canonical: "Slot#y",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/entity/vehicle/MinecartFurnace",
            "net/minecraft/class_1696",
        ],
        fields: &["fuel"],
        canonical: "MinecartFurnace#fuel",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/entity/item/ItemEntity",
            "net/minecraft/class_1542",
        ],
        fields: &["health"],
        canonical: "ItemEntity#health",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/world/effect/MobEffectInstance",
            "net/minecraft/class_1293",
        ],
        fields: &["hiddenEffect"],
        canonical: "MobEffectInstance#hiddenEffect",
        kind: AccessorValueKind::Ref,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/nbt/NbtAccounter",
            "net/minecraft/class_2505",
        ],
        fields: &["usage"],
        canonical: "NbtAccounter#usage",
        kind: AccessorValueKind::Int,
    },
    SafeAccessorField {
        classes: &[
            "net/minecraft/gametest/framework/GameTestHelper",
            "net/minecraft/class_4516",
        ],
        fields: &["finalCheckAdded"],
        canonical: "GameTestHelper#finalCheckAdded",
        kind: AccessorValueKind::Int,
    },
];

/// Verified vanilla methods eligible for Tier-2 simple method forwarding via
/// `@Invoker` under `BoundedJvmShim`. Destructive/allocating/world-mutating
/// calls (`<init>`, `discard`, `kill`, `die`, `hurt`, `teleportTo`, `setBlock`,
/// `spawnItemParticles`) remain strictly excluded and fail closed to Tier 3.
const TIER2_FORWARD_INVOKER_METHODS: &[SafeInvokerMethod] = &[
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["setRot", "setRotation", "method_5636"],
        canonical: "Entity#setRot",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["setYRot", "setYaw", "method_36456"],
        canonical: "Entity#setYRot",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["setXRot", "setPitch", "method_36457"],
        canonical: "Entity#setXRot",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["setOnGround", "method_24830"],
        canonical: "Entity#setOnGround",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["setDeltaMovement", "setVelocity", "method_18799"],
        canonical: "Entity#setDeltaMovement",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["setPos", "setPosition", "method_5814"],
        canonical: "Entity#setPos",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["setAirSupply", "setAir", "method_5854"],
        canonical: "Entity#setAirSupply",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["setTicksFrozen", "setFrozenTicks", "method_32317"],
        canonical: "Entity#setTicksFrozen",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["setSilent", "method_5803"],
        canonical: "Entity#setSilent",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["setNoGravity", "method_5875"],
        canonical: "Entity#setNoGravity",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["setInvisible", "method_5648"],
        canonical: "Entity#setInvisible",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["setInvulnerable", "method_5684"],
        canonical: "Entity#setInvulnerable",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/Entity",
            "net/minecraft/class_1297",
        ],
        methods: &["extinguishFire", "method_5702"],
        canonical: "Entity#extinguishFire",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/LivingEntity",
            "net/minecraft/class_1309",
        ],
        methods: &["heal", "method_6025"],
        canonical: "LivingEntity#heal",
    },
    SafeInvokerMethod {
        classes: &[
            "net/minecraft/world/entity/LivingEntity",
            "net/minecraft/class_1309",
        ],
        methods: &["setHealth", "method_6033"],
        canonical: "LivingEntity#setHealth",
    },
];

/// Parse exactly one JVM field type descriptor from the front of `sig`.
/// Rejects `void`, empty/unterminated class names, multi-dimensional arrays,
/// and any forbidden host class reference.
fn parse_single_jvm_type(sig: &str, allow_array: bool) -> Option<(AccessorValueKind, &str)> {
    let mut bytes = sig.bytes();
    let first = bytes.next()?;
    match first {
        b'Z' | b'B' | b'C' | b'S' | b'I' | b'J' => Some((AccessorValueKind::Int, &sig[1..])),
        b'F' | b'D' => Some((AccessorValueKind::Float, &sig[1..])),
        b'L' => {
            let semi = sig.find(';')?;
            let internal = &sig[1..semi];
            if internal.is_empty()
                || internal.contains(';')
                || internal.contains('(')
                || internal.contains(')')
                || is_forbidden_host_class(internal)
            {
                return None;
            }
            Some((AccessorValueKind::Ref, &sig[semi + 1..]))
        }
        b'[' if allow_array => {
            let (_, rest) = parse_single_jvm_type(&sig[1..], false)?;
            Some((AccessorValueKind::Ref, rest))
        }
        _ => None,
    }
}

/// Parse a JVM method descriptor `(P1P2...)R` into `(param_kinds, return_kind)`.
/// Returns `None` on empty, malformed, or forbidden-host descriptors.
fn parse_method_descriptor_types(
    descriptor: &str,
) -> Option<(Vec<AccessorValueKind>, Option<AccessorValueKind>)> {
    let rest = descriptor.strip_prefix('(')?;
    let close = rest.find(')')?;
    let mut params_str = &rest[..close];
    let ret_str = &rest[close + 1..];
    let mut params = Vec::new();
    while !params_str.is_empty() {
        let (kind, next) = parse_single_jvm_type(params_str, true)?;
        params.push(kind);
        params_str = next;
    }
    if ret_str == "V" {
        return Some((params, None));
    }
    let (ret_kind, trailing) = parse_single_jvm_type(ret_str, true)?;
    if !trailing.is_empty() {
        return None;
    }
    Some((params, Some(ret_kind)))
}

/// Statically verify raw JVM `Code` bytes for a simple `@Accessor`/`@Invoker`
/// proxy. Empty code (abstract Mixin interface method) and straight-line
/// load/field/invoke/return sequences pass; control flow, `invokedynamic`,
/// object/array allocation, `athrow`, monitors, and unknown/truncated opcodes
/// fail closed.
pub fn verify_simple_member_bytecode(code: &[u8]) -> MemberBytecodeVerdict {
    if code.is_empty() {
        return MemberBytecodeVerdict::SimpleProxy;
    }
    let mut pc = 0usize;
    while pc < code.len() {
        let Some(&opcode) = code.get(pc) else {
            return MemberBytecodeVerdict::UnsupportedOpcode(0xFF);
        };
        let Some(width) = jvms_insn_width(code, pc) else {
            return MemberBytecodeVerdict::UnsupportedOpcode(opcode);
        };
        let allowed = matches!(
            opcode,
            // nop, aconst_null..sipush
            0x00..=0x11
            // iload..aload and shorthand iload_0..aload_3
            | 0x15..=0x2D
            // pop, pop2, dup
            | 0x57..=0x59
            // ireturn..return
            | 0xAC..=0xB1
            // getstatic, putstatic, getfield, putfield
            | 0xB2..=0xB5
            // invokevirtual, invokespecial, invokestatic, invokeinterface
            | 0xB6..=0xB9
            // checkcast
            | 0xC0
        );
        if !allowed {
            return MemberBytecodeVerdict::UnsupportedOpcode(opcode);
        }
        pc += width;
    }
    MemberBytecodeVerdict::SimpleProxy
}

/// Verify one method inside a compiled `.class` file for Tier-2 simple
/// `@Accessor`/`@Invoker` proxy safety, checking both opcodes and constant-pool
/// field/method/class references against [`is_forbidden_host_class`].
pub fn verify_class_member_bytecode(
    class_bytes: &[u8],
    method_name: &str,
    method_descriptor: &str,
) -> MemberBytecodeVerdict {
    let Ok(class) = parse_class_methods(class_bytes) else {
        return MemberBytecodeVerdict::MalformedClass;
    };
    let Some(method) = class
        .methods
        .iter()
        .find(|m| m.name == method_name && m.descriptor == method_descriptor)
    else {
        return MemberBytecodeVerdict::MalformedClass;
    };
    let opcode_verdict = verify_simple_member_bytecode(&method.code);
    if opcode_verdict != MemberBytecodeVerdict::SimpleProxy {
        return opcode_verdict;
    }
    let code = method.code.as_slice();
    let mut pc = 0usize;
    while pc < code.len() {
        let Some(&opcode) = code.get(pc) else {
            return MemberBytecodeVerdict::UnsupportedOpcode(0xFF);
        };
        let Some(width) = jvms_insn_width(code, pc) else {
            return MemberBytecodeVerdict::UnsupportedOpcode(opcode);
        };
        match opcode {
            0xB2..=0xB5 => {
                let Some(index) = read_u2(code, pc + 1) else {
                    return MemberBytecodeVerdict::UnsupportedOpcode(opcode);
                };
                match class.resolve_field_reference(index) {
                    Ok((owner, _, _)) => {
                        if is_forbidden_host_class(&owner) {
                            return MemberBytecodeVerdict::ForbiddenHostReference;
                        }
                    }
                    Err(_) => return MemberBytecodeVerdict::MalformedClass,
                }
            }
            0xB6..=0xB9 => {
                let Some(index) = read_u2(code, pc + 1) else {
                    return MemberBytecodeVerdict::UnsupportedOpcode(opcode);
                };
                match class.resolve_method_reference(index) {
                    Ok((owner, name, _)) => {
                        if is_forbidden_host_class(&owner) || name == "<init>" || name == "<clinit>"
                        {
                            return MemberBytecodeVerdict::ForbiddenHostReference;
                        }
                    }
                    Err(_) => return MemberBytecodeVerdict::MalformedClass,
                }
            }
            0xC0 => {
                let Some(index) = read_u2(code, pc + 1) else {
                    return MemberBytecodeVerdict::UnsupportedOpcode(opcode);
                };
                match class.resolve_class_name(index) {
                    Ok(target) => {
                        if is_forbidden_host_class(&target) {
                            return MemberBytecodeVerdict::ForbiddenHostReference;
                        }
                    }
                    Err(_) => return MemberBytecodeVerdict::MalformedClass,
                }
            }
            _ => {}
        }
        pc += width;
    }
    MemberBytecodeVerdict::SimpleProxy
}

fn lift_tier2_accessor_site(
    site: &MixinSite,
) -> Result<LiftedTier2AccessorBinding, Tier2MemberRejection> {
    if site.annotation != MixinAnnotationKind::Accessor {
        return Err(Tier2MemberRejection::UnsupportedAnnotation);
    }
    if site.captures_locals {
        return Err(Tier2MemberRejection::CapturesLocals);
    }
    let class = normalize_class(&site.target_class);
    if class.is_empty() || is_forbidden_host_class(&class) {
        return Err(Tier2MemberRejection::ForbiddenHostClass);
    }
    let name = strip_mixin_member_prefix(site.handler_name.as_str());
    let (params, ret) = parse_method_descriptor_types(&site.handler_descriptor)
        .ok_or(Tier2MemberRejection::OpaqueSignature)?;

    let is_setter_name = name
        .strip_prefix("set")
        .is_some_and(|rest| rest.chars().next().is_some_and(char::is_uppercase));
    let is_getter_name = name.starts_with("get") || name.starts_with("is");

    let (access, sig_value_kind) = match (is_setter_name, is_getter_name, params.as_slice(), ret) {
        (true, _, [param_kind], None) => (AccessorAccessKind::Write, *param_kind),
        (_, true, [], Some(ret_kind)) => (AccessorAccessKind::Read, ret_kind),
        _ => return Err(Tier2MemberRejection::OpaqueSignature),
    };

    let fields = if site.target_method != site.handler_name {
        vec![site.target_method.clone()]
    } else {
        let candidates = infer_accessor_field_names(name);
        if candidates.is_empty() {
            return Err(Tier2MemberRejection::OpaqueSignature);
        }
        candidates
    };

    let row = match access {
        AccessorAccessKind::Read => SAFE_ACCESSOR_FIELDS
            .iter()
            .find(|r| {
                r.classes.contains(&class.as_str())
                    && fields.iter().any(|f| r.fields.contains(&f.as_str()))
            })
            .ok_or(Tier2MemberRejection::UnknownField)?,
        AccessorAccessKind::Write => {
            if let Some(writable) = SAFE_WRITABLE_ACCESSOR_FIELDS.iter().find(|r| {
                r.classes.contains(&class.as_str())
                    && fields.iter().any(|f| r.fields.contains(&f.as_str()))
            }) {
                writable
            } else if SAFE_ACCESSOR_FIELDS.iter().any(|r| {
                r.classes.contains(&class.as_str())
                    && fields.iter().any(|f| r.fields.contains(&f.as_str()))
            }) {
                return Err(Tier2MemberRejection::ReadOnlyFieldWrite);
            } else {
                return Err(Tier2MemberRejection::UnknownField);
            }
        }
    };

    if row.kind != sig_value_kind {
        return Err(Tier2MemberRejection::OpaqueSignature);
    }

    Ok(LiftedTier2AccessorBinding {
        site: site.clone(),
        field: row.canonical.to_string(),
        access,
        value_kind: row.kind,
        tier: crate::fallback::ExecutionTier::BoundedJvmShim,
    })
}

fn lift_tier2_invoker_site(
    site: &MixinSite,
    mappings: &TinyV2MappingTable,
) -> Result<LiftedTier2InvokerBinding, Tier2MemberRejection> {
    if site.annotation != MixinAnnotationKind::Invoker {
        return Err(Tier2MemberRejection::UnsupportedAnnotation);
    }
    if site.captures_locals {
        return Err(Tier2MemberRejection::CapturesLocals);
    }
    let target_method = if site.target_method != site.handler_name {
        site.target_method.clone()
    } else {
        infer_invoker_target_name(site.handler_name.as_str())
            .ok_or(Tier2MemberRejection::OpaqueSignature)?
    };
    if target_method == "<init>" || target_method == "<clinit>" {
        return Err(Tier2MemberRejection::ConstructorTarget);
    }
    // Validate that the invoker descriptor carries only simple non-forbidden
    // parameter and return types.
    parse_method_descriptor_types(&site.handler_descriptor)
        .ok_or(Tier2MemberRejection::OpaqueSignature)?;

    let (canonical_class, canonical_method) =
        mappings.canonical_target(&site.target_class, &target_method);
    let class = normalize_class(canonical_class.as_ref());
    if class.is_empty() || is_forbidden_host_class(&class) {
        return Err(Tier2MemberRejection::ForbiddenHostClass);
    }

    if let Some(row) = SAFE_INVOKER_METHODS
        .iter()
        .find(|r| r.classes.contains(&class.as_str()) && r.methods.contains(&canonical_method))
    {
        return Ok(LiftedTier2InvokerBinding {
            site: site.clone(),
            method: row.canonical.to_string(),
            is_read_only: true,
            tier: crate::fallback::ExecutionTier::BoundedJvmShim,
        });
    }

    let row = TIER2_FORWARD_INVOKER_METHODS
        .iter()
        .find(|r| r.classes.contains(&class.as_str()) && r.methods.contains(&canonical_method))
        .ok_or(Tier2MemberRejection::UnknownMethod)?;

    Ok(LiftedTier2InvokerBinding {
        site: site.clone(),
        method: row.canonical.to_string(),
        is_read_only: false,
        tier: crate::fallback::ExecutionTier::BoundedJvmShim,
    })
}

/// Statically lift simple read/write `@Accessor` and simple forwarding
/// `@Invoker` sites to Tier 2 (`BoundedJvmShim`), using the built-in
/// Intermediary→Mojmap anchors. Non-`@Accessor`/non-`@Invoker` sites are
/// skipped (they remain [`lift_mixin_sites`]' responsibility).
pub fn lift_tier2_member_sites(sites: &[MixinSite]) -> LiftedTier2MemberPlan {
    lift_tier2_member_sites_with_mappings(sites, &TinyV2MappingTable::default())
}

/// [`lift_tier2_member_sites`] with an explicit Intermediary→canonical mapping
/// table merged in.
pub fn lift_tier2_member_sites_with_mappings(
    sites: &[MixinSite],
    mappings: &TinyV2MappingTable,
) -> LiftedTier2MemberPlan {
    lift_tier2_member_sites_with_bytecode(sites, mappings, &std::collections::BTreeMap::new())
}

/// [`lift_tier2_member_sites_with_mappings`] with optional per-handler raw JVM
/// `Code` bytes keyed by `(mixin_class, handler_name)`. Any handler whose
/// bytecode fails [`verify_simple_member_bytecode`] is rejected fail-closed as
/// [`Tier2MemberRejection::UnsupportedBytecode`] (Tier 3).
pub fn lift_tier2_member_sites_with_bytecode(
    sites: &[MixinSite],
    mappings: &TinyV2MappingTable,
    handler_bytecode: &std::collections::BTreeMap<(String, String), Vec<u8>>,
) -> LiftedTier2MemberPlan {
    let mut plan = LiftedTier2MemberPlan::default();
    for site in sites {
        if site.annotation != MixinAnnotationKind::Accessor
            && site.annotation != MixinAnnotationKind::Invoker
        {
            continue;
        }
        if let Some(code) =
            handler_bytecode.get(&(site.mixin_class.clone(), site.handler_name.clone()))
        {
            if verify_simple_member_bytecode(code) != MemberBytecodeVerdict::SimpleProxy {
                plan.rejected
                    .push((site.clone(), Tier2MemberRejection::UnsupportedBytecode));
                continue;
            }
        }
        match site.annotation {
            MixinAnnotationKind::Accessor => match lift_tier2_accessor_site(site) {
                Ok(binding) => plan.accessors.push(binding),
                Err(reason) => plan.rejected.push((site.clone(), reason)),
            },
            MixinAnnotationKind::Invoker => match lift_tier2_invoker_site(site, mappings) {
                Ok(binding) => plan.invokers.push(binding),
                Err(reason) => plan.rejected.push((site.clone(), reason)),
            },
            _ => {}
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(target_class: &str, target_method: &str, at: InjectPoint) -> MixinSite {
        MixinSite {
            mixin_class: "com.example.mixin.StandardMixin".into(),
            target_class: target_class.into(),
            target_method: target_method.into(),
            annotation: MixinAnnotationKind::Inject,
            at: Some(at),
            cancellable: false,
            captures_locals: false,
            handler_name: "handler".into(),
            handler_descriptor: "()V".into(),
        }
    }

    fn only_binding(verdict: &MixinLiftVerdict) -> &LiftedBinding {
        match verdict {
            MixinLiftVerdict::FullyLiftable(bindings) if bindings.len() == 1 => &bindings[0],
            other => panic!("expected exactly one lifted binding, got {other:?}"),
        }
    }

    fn only_unliftable(verdict: &MixinLiftVerdict) -> &UnliftableReason {
        match verdict {
            MixinLiftVerdict::RequiresFallback { unliftable, .. } if unliftable.len() == 1 => {
                &unliftable[0].1
            }
            other => panic!("expected exactly one unliftable site, got {other:?}"),
        }
    }

    #[test]
    fn empty_sites_is_fully_liftable() {
        assert_eq!(
            lift_mixin_sites(&[]),
            MixinLiftVerdict::FullyLiftable(vec![])
        );
    }

    /// Every standard hook lifts from both Mojang dot and slash class names.
    #[test]
    fn all_standard_hooks_lift_mojang_dot_and_slash_names() {
        let cases: &[(&str, &str, InjectPoint, StandardEventHook)] = &[
            (
                "net.minecraft.world.entity.LivingEntity",
                "hurt",
                InjectPoint::Head,
                StandardEventHook::EntityDamagePre,
            ),
            (
                "net.minecraft.world.entity.LivingEntity",
                "hurt",
                InjectPoint::Tail,
                StandardEventHook::EntityDamagePost,
            ),
            (
                "net.minecraft.server.level.ServerPlayerGameMode",
                "destroyBlock",
                InjectPoint::Head,
                StandardEventHook::BlockBreakPre,
            ),
            (
                "net.minecraft.server.level.ServerPlayerGameMode",
                "destroyBlock",
                InjectPoint::Return,
                StandardEventHook::BlockBreakPost,
            ),
            (
                "net.minecraft.world.item.BlockItem",
                "place",
                InjectPoint::Head,
                StandardEventHook::BlockPlacePre,
            ),
            (
                "net.minecraft.world.item.BlockItem",
                "place",
                InjectPoint::Tail,
                StandardEventHook::BlockPlacePost,
            ),
            (
                "net.minecraft.server.level.ServerLevel",
                "tick",
                InjectPoint::Head,
                StandardEventHook::ServerTickPre,
            ),
            (
                "net.minecraft.server.level.ServerLevel",
                "tick",
                InjectPoint::Tail,
                StandardEventHook::ServerTickPost,
            ),
            (
                "net.minecraft.world.entity.player.Player",
                "tick",
                InjectPoint::Head,
                StandardEventHook::PlayerTickPre,
            ),
            (
                "net.minecraft.world.entity.player.Player",
                "tick",
                InjectPoint::Tail,
                StandardEventHook::PlayerTickPost,
            ),
            (
                "net.minecraft.server.network.ServerGamePacketListenerImpl",
                "handleChat",
                InjectPoint::Head,
                StandardEventHook::ServerChat,
            ),
            (
                "net.minecraft.server.players.PlayerList",
                "placeNewPlayer",
                InjectPoint::Head,
                StandardEventHook::PlayerJoin,
            ),
            (
                "net.minecraft.server.players.PlayerList",
                "remove",
                InjectPoint::Head,
                StandardEventHook::PlayerLeave,
            ),
            (
                "net.minecraft.world.level.block.state.BlockBehaviour",
                "useWithoutItem",
                InjectPoint::Head,
                StandardEventHook::BlockInteract,
            ),
            (
                "net.minecraft.world.level.block.state.BlockBehaviour",
                "useItemOn",
                InjectPoint::Head,
                StandardEventHook::BlockInteract,
            ),
        ];
        assert_eq!(
            cases
                .iter()
                .map(|(_, _, _, h)| *h)
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            14,
            "test table must exercise all 14 StandardEventHook variants"
        );
        for (class, method, at, want) in cases {
            for name in [class.replace('.', "/"), (*class).to_string()] {
                let verdict = lift_mixin_sites(&[site(&name, method, at.clone())]);
                assert_eq!(
                    only_binding(&verdict).hook,
                    *want,
                    "{name}#{method} @ {at:?}"
                );
            }
        }
    }

    /// Intermediary (and Yarn-named) aliases verified against the pinned
    /// 1.21.1 mappings resolve to the same hooks.
    #[test]
    fn intermediary_and_yarn_aliases_lift() {
        let cases: &[(&str, &str, InjectPoint, StandardEventHook)] = &[
            (
                "net/minecraft/class_1309",
                "method_5643",
                InjectPoint::Head,
                StandardEventHook::EntityDamagePre,
            ),
            (
                "net/minecraft/class_1297",
                "method_5643",
                InjectPoint::Tail,
                StandardEventHook::EntityDamagePost,
            ),
            (
                "net/minecraft/class_3225",
                "method_14266",
                InjectPoint::Head,
                StandardEventHook::BlockBreakPre,
            ),
            (
                "net/minecraft/class_3225",
                "tryBreakBlock",
                InjectPoint::Tail,
                StandardEventHook::BlockBreakPost,
            ),
            (
                "net/minecraft/class_1747",
                "method_7712",
                InjectPoint::Head,
                StandardEventHook::BlockPlacePre,
            ),
            (
                "net/minecraft/class_1747",
                "method_7708",
                InjectPoint::Tail,
                StandardEventHook::BlockPlacePost,
            ),
            (
                "net/minecraft/class_3218",
                "method_18765",
                InjectPoint::Head,
                StandardEventHook::ServerTickPre,
            ),
            (
                "net/minecraft/class_1657",
                "method_5773",
                InjectPoint::Head,
                StandardEventHook::PlayerTickPre,
            ),
            (
                "net/minecraft/class_3222",
                "method_14226",
                InjectPoint::Tail,
                StandardEventHook::PlayerTickPost,
            ),
            (
                "net/minecraft/class_3244",
                "method_12048",
                InjectPoint::Head,
                StandardEventHook::ServerChat,
            ),
            (
                "net/minecraft/class_2792",
                "onChatMessage",
                InjectPoint::Head,
                StandardEventHook::ServerChat,
            ),
            (
                "net/minecraft/class_3324",
                "method_14570",
                InjectPoint::Head,
                StandardEventHook::PlayerJoin,
            ),
            (
                "net/minecraft/class_3324",
                "method_14611",
                InjectPoint::Return,
                StandardEventHook::PlayerLeave,
            ),
            (
                "net/minecraft/class_4970",
                "method_55766",
                InjectPoint::Head,
                StandardEventHook::BlockInteract,
            ),
            (
                "net/minecraft/class_4970",
                "method_55765",
                InjectPoint::Head,
                StandardEventHook::BlockInteract,
            ),
            (
                "net/minecraft/class_4970$class_4971",
                "method_55781",
                InjectPoint::Head,
                StandardEventHook::BlockInteract,
            ),
            (
                "net/minecraft/class_4970$class_4971",
                "method_55780",
                InjectPoint::Head,
                StandardEventHook::BlockInteract,
            ),
        ];
        for (class, method, at, want) in cases {
            let verdict = lift_mixin_sites(&[site(class, method, at.clone())]);
            assert_eq!(only_binding(&verdict).hook, *want, "{class}#{method}");
        }
    }

    /// Descriptor-form class names (`L...;`) normalize like slash names.
    #[test]
    fn descriptor_class_names_normalize() {
        let verdict = lift_mixin_sites(&[site(
            "Lnet/minecraft/server/players/PlayerList;",
            "remove",
            InjectPoint::Head,
        )]);
        assert_eq!(only_binding(&verdict).hook, StandardEventHook::PlayerLeave);
    }

    #[test]
    fn non_inject_annotations_all_fail_closed() {
        for annotation in [
            MixinAnnotationKind::Overwrite,
            MixinAnnotationKind::Redirect,
            MixinAnnotationKind::ModifyVariable,
            MixinAnnotationKind::ModifyArg,
            MixinAnnotationKind::ModifyConstant,
            MixinAnnotationKind::Accessor,
            MixinAnnotationKind::Invoker,
            MixinAnnotationKind::Unknown("@Survive".into()),
        ] {
            let mut s = site(
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
                InjectPoint::Head,
            );
            s.annotation = annotation.clone();
            assert_eq!(
                only_unliftable(&lift_mixin_sites(&[s])),
                &UnliftableReason::UnsupportedAnnotation,
                "{annotation:?}"
            );
        }
    }

    #[test]
    fn local_capture_fails_closed() {
        let mut s = site(
            "net/minecraft/world/entity/LivingEntity",
            "hurt",
            InjectPoint::Head,
        );
        s.captures_locals = true;
        assert_eq!(
            only_unliftable(&lift_mixin_sites(&[s])),
            &UnliftableReason::CapturesLocals
        );
    }

    #[test]
    fn non_standard_inject_points_fail_closed() {
        for at in [
            Some(InjectPoint::Invoke("net/minecraft/x/f".into())),
            Some(InjectPoint::Field("field_1234".into())),
            Some(InjectPoint::Other("INVOKE_DYNAMIC".into())),
            Some(InjectPoint::Other("TAIL;INVOKE".into())),
            None,
        ] {
            let mut s = site(
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
                InjectPoint::Head,
            );
            s.at = at.clone();
            assert_eq!(
                only_unliftable(&lift_mixin_sites(&[s])),
                &UnliftableReason::UnsupportedInjectPoint,
                "{at:?}"
            );
        }
    }

    #[test]
    fn cancellable_post_hooks_fail_closed() {
        // TAIL/RETURN run after the vanilla work: they cannot be cancelled.
        for at in [InjectPoint::Tail, InjectPoint::Return] {
            for (class, method) in [
                ("net/minecraft/world/entity/LivingEntity", "hurt"),
                ("net/minecraft/server/level/ServerLevel", "tick"),
                ("net/minecraft/server/players/PlayerList", "placeNewPlayer"),
            ] {
                let mut s = site(class, method, at.clone());
                s.cancellable = true;
                assert_eq!(
                    only_unliftable(&lift_mixin_sites(&[s])),
                    &UnliftableReason::NonCancellablePostHook,
                    "{class}#{method} @ {at:?}"
                );
            }
        }
        // ...but cancellable HEAD/single-phase-pre hooks are legitimate.
        for (class, method, want) in [
            (
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
                StandardEventHook::EntityDamagePre,
            ),
            (
                "net/minecraft/server/level/ServerPlayerGameMode",
                "destroyBlock",
                StandardEventHook::BlockBreakPre,
            ),
            (
                "net/minecraft/server/network/ServerGamePacketListenerImpl",
                "handleChat",
                StandardEventHook::ServerChat,
            ),
        ] {
            let mut s = site(class, method, InjectPoint::Head);
            s.cancellable = true;
            let binding = only_binding(&lift_mixin_sites(&[s])).clone();
            assert_eq!(binding.hook, want);
            assert!(binding.cancellable);
        }
    }

    #[test]
    fn unknown_or_out_of_scope_targets_fail_closed() {
        // Valkyrien Skies 2-shaped deep physics/chunk internals, unknown
        // intermediary classes, and real vanilla methods outside the table.
        for (class, method) in [
            ("net/minecraft/world/level/chunk/LevelChunk", "method_12205"),
            ("org/valkyrienskies/core/impl/shadow/VSPhysics", "tick"),
            ("net/minecraft/class_12345", "method_99999"),
            ("net/minecraft/server/level/ServerLevel", "addPlayer"),
            ("net/minecraft/world/entity/LivingEntity", "method_6007"),
            // Broad vanilla methods deliberately outside the hook scope:
            // LivingEntity.tick is neither `Entity.tick` (all entities →
            // EntityTick) nor `Player.tick` (PlayerTick*) — the shim can
            // narrow neither population, so it must never lift.
            ("net/minecraft/world/entity/LivingEntity", "tick"),
            ("net/minecraft/class_1309", "method_5773"),
            // Player.hurt / ServerPlayer.hurt stay unmapped (narrow dispatch).
            ("net/minecraft/class_1657", "method_5643"),
            ("net/minecraft/server/level/ServerPlayer", "hurt"),
        ] {
            assert_eq!(
                only_unliftable(&lift_mixin_sites(&[site(class, method, InjectPoint::Head)])),
                &UnliftableReason::UnknownTarget,
                "{class}#{method}"
            );
        }
    }

    #[test]
    fn one_bad_site_fails_the_whole_mod() {
        let mut bad = site(
            "net/minecraft/world/entity/LivingEntity",
            "hurt",
            InjectPoint::Return,
        );
        bad.annotation = MixinAnnotationKind::Redirect;
        let good = site(
            "net/minecraft/server/level/ServerPlayerGameMode",
            "destroyBlock",
            InjectPoint::Head,
        );
        match lift_mixin_sites(&[good.clone(), bad]) {
            MixinLiftVerdict::RequiresFallback { lifted, unliftable } => {
                assert_eq!(lifted.len(), 1);
                assert_eq!(lifted[0].hook, StandardEventHook::BlockBreakPre);
                assert_eq!(unliftable.len(), 1);
                assert_eq!(unliftable[0].1, UnliftableReason::UnsupportedAnnotation);
            }
            other => panic!("expected RequiresFallback, got {other:?}"),
        }
    }

    #[test]
    fn verdict_summary_names_hooks_and_rejections() {
        let lifted = lift_mixin_sites(&[
            site(
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
                InjectPoint::Head,
            ),
            site(
                "net/minecraft/server/level/ServerLevel",
                "tick",
                InjectPoint::Tail,
            ),
        ]);
        let summary = lifted.format_lift_summary();
        assert!(
            summary.starts_with("fully liftable: 2 site(s) bound"),
            "{summary}"
        );
        assert!(summary.contains("EntityDamagePre"), "{summary}");
        assert!(summary.contains("ServerTickPost"), "{summary}");

        let mut bad = site("net/minecraft/x/Unknown", "y", InjectPoint::Head);
        bad.annotation = MixinAnnotationKind::ModifyConstant;
        let mixed = lift_mixin_sites(&[bad]);
        let summary = mixed.format_lift_summary();
        assert!(summary.contains("0 site(s)"), "{summary}");
        assert!(summary.contains("1 unliftable"), "{summary}");
        assert!(summary.contains("net/minecraft/x/Unknown#y"), "{summary}");
        assert!(summary.contains("UnsupportedAnnotation"), "{summary}");

        assert_eq!(
            lift_mixin_sites(&[]).format_lift_summary(),
            "fully liftable: 0 sites"
        );
    }
    // -------------------------------------------------------------------
    // MixinExtras `@ModifyReturnValue`
    // -------------------------------------------------------------------

    fn annotation_kind(descriptor: &str) -> Option<MixinAnnotationKind> {
        mixin_annotation_kind_from_descriptor(descriptor)
    }

    #[test]
    fn mixin_extras_descriptors_are_classified() {
        assert_eq!(
            annotation_kind("Lcom/llamalad7/mixinextras/injector/ModifyReturnValue;"),
            Some(MixinAnnotationKind::ModifyReturnValue)
        );
        assert_eq!(
            annotation_kind("@ModifyReturnValue"),
            Some(MixinAnnotationKind::ModifyReturnValue)
        );
        assert_eq!(
            annotation_kind("Lorg/spongepowered/asm/mixin/injection/Inject;"),
            Some(MixinAnnotationKind::Inject)
        );
        assert_eq!(
            annotation_kind("Lorg/spongepowered/asm/mixin/Overwrite;"),
            Some(MixinAnnotationKind::Overwrite)
        );
        assert_eq!(
            annotation_kind("Lorg/spongepowered/asm/mixin/gen/Accessor;"),
            Some(MixinAnnotationKind::Accessor)
        );
        // Unknown Mixin/MixinExtras members stay fail-closed, and
        // non-mixin annotations are not claimed at all.
        assert!(matches!(
            annotation_kind("Lcom/llamalad7/mixinextras/injector/WrapOperation;"),
            Some(MixinAnnotationKind::Unknown(_))
        ));
        assert!(matches!(
            annotation_kind("Lorg/spongepowered/asm/mixin/Survive;"),
            Some(MixinAnnotationKind::Unknown(_))
        ));
        assert_eq!(annotation_kind("Ljava/lang/Override;"), None);
        assert_eq!(annotation_kind("Lorg/jetbrains/annotations/NotNull;"), None);
        // The new kind is an injection, never a declaration.
        assert_eq!(
            MixinAnnotationKind::ModifyReturnValue.member_kind(),
            MixinMemberKind::Injection
        );
        assert_eq!(
            MixinAnnotationKind::ModifyReturnValue.as_str(),
            "@ModifyReturnValue"
        );

        // A producer that predates the annotation reports it as
        // `Unknown("@Name")`; the lifter re-classifies such a name instead
        // of failing closed on a known annotation.
        let mut s = site(
            "net/minecraft/world/entity/player/Player",
            "canEat",
            InjectPoint::Head,
        );
        s.annotation = MixinAnnotationKind::Unknown("@ModifyReturnValue".into());
        s.at = None;
        let binding = only_binding(&lift_mixin_sites(&[s])).clone();
        assert_eq!(binding.kind, LiftedHookKind::ReturnValueOverride);
        assert_eq!(binding.hook, StandardEventHook::PlayerCanEatQuery);

        // A genuinely unknown annotation still fails closed.
        let mut unknown = site(
            "net/minecraft/world/entity/player/Player",
            "canEat",
            InjectPoint::Head,
        );
        unknown.annotation = MixinAnnotationKind::Unknown("@Survive".into());
        assert_eq!(
            only_unliftable(&lift_mixin_sites(&[unknown])),
            &UnliftableReason::UnsupportedAnnotation
        );
    }

    #[test]
    fn modify_return_value_lifts_on_value_returning_targets() {
        for (class, method, want) in [
            (
                "net.minecraft.world.entity.player.Player",
                "canEat",
                StandardEventHook::PlayerCanEatQuery,
            ),
            (
                "net/minecraft/world/item/Item",
                "useOn",
                StandardEventHook::ItemUseOnBlock,
            ),
            (
                "net/minecraft/world/level/block/FenceBlock",
                "connectsTo",
                StandardEventHook::BlockConnectQuery,
            ),
            (
                "net/minecraft/world/level/block/CampfireBlock",
                "isSmokeSource",
                StandardEventHook::CampfireSmokeQuery,
            ),
            (
                "net/minecraft/world/level/block/CropBlock",
                "mayPlaceOn",
                StandardEventHook::PlantPlaceQuery,
            ),
            (
                "net/minecraft/world/level/material/FlowingFluid",
                "canPassThrough",
                StandardEventHook::FluidPassQuery,
            ),
            (
                "net/minecraft/server/MinecraftServer",
                "reloadResources",
                StandardEventHook::ResourceReload,
            ),
        ] {
            let mut s = site(class, method, InjectPoint::Head);
            s.annotation = MixinAnnotationKind::ModifyReturnValue;
            // MixinExtras carries no `@At`; the lifter must not require one.
            s.at = None;
            let binding = only_binding(&lift_mixin_sites(&[s])).clone();
            assert_eq!(binding.hook, want, "{class}#{method}");
            assert_eq!(binding.kind, LiftedHookKind::ReturnValueOverride);
            assert!(binding.cancellable, "{class}#{method}");
        }
    }

    #[test]
    fn modify_return_value_on_void_or_unknown_targets_fails_closed() {
        for (class, method) in [
            ("net/minecraft/world/entity/LivingEntity", "hurt"),
            ("net/minecraft/server/level/ServerLevel", "tick"),
            ("net/minecraft/server/players/PlayerList", "placeNewPlayer"),
            // An entity's `save` shares the row with `load`, which returns
            // nothing, so the row cannot prove a return value.
            ("net/minecraft/world/entity/Entity", "save"),
        ] {
            let mut s = site(class, method, InjectPoint::Head);
            s.annotation = MixinAnnotationKind::ModifyReturnValue;
            s.at = None;
            assert_eq!(
                only_unliftable(&lift_mixin_sites(&[s])),
                &UnliftableReason::ReturnValueRequired,
                "{class}#{method}"
            );
        }
        let mut unknown = site("net/minecraft/world/level/chunk/LevelChunk", "method_12205", InjectPoint::Head);
        unknown.annotation = MixinAnnotationKind::ModifyReturnValue;
        unknown.at = None;
        assert_eq!(
            only_unliftable(&lift_mixin_sites(&[unknown])),
            &UnliftableReason::UnknownTarget
        );
    }

    // -------------------------------------------------------------------
    // Allowlisted `@At("INVOKE")` / `@At("FIELD")`
    // -------------------------------------------------------------------

    #[test]
    fn allowlisted_invoke_points_lift_to_their_lifecycle_hook() {
        let cases: &[(&str, &str, &str, StandardEventHook)] = &[
            (
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
                "Lnet/minecraft/world/entity/LivingEntity;actuallyHurt(DamageSource,F)V",
                StandardEventHook::EntityDamageApply,
            ),
            (
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
                "net/minecraft/world/entity/LivingEntity#applyArmorCalculations",
                StandardEventHook::EntityDamageApply,
            ),
            (
                "net.minecraft.server.level.ServerPlayerGameMode",
                "destroyBlock",
                "Lnet/minecraft/world/level/block/Block;playerWillDestroy",
                StandardEventHook::BlockBreakPre,
            ),
            (
                "net/minecraft/world/entity/player/Player",
                "tick",
                "Lnet/minecraft/world/food/FoodData;tick()V",
                StandardEventHook::PlayerFoodTick,
            ),
            (
                "net/minecraft/server/level/ServerLevel",
                "tickBlockEntities",
                "Lnet/minecraft/world/level/block/entity/TickingBlockEntity;tick",
                StandardEventHook::BlockEntityTick,
            ),
            (
                "net/minecraft/world/entity/LivingEntity",
                "die",
                "Lnet/minecraft/world/entity/LivingEntity;dropAllDeathLoot",
                StandardEventHook::EntityDeath,
            ),
        ];
        for (class, method, detail, want) in cases {
            let verdict = lift_mixin_sites(&[site(
                class,
                method,
                InjectPoint::Invoke((*detail).to_string()),
            )]);
            let binding = only_binding(&verdict).clone();
            assert_eq!(binding.hook, *want, "{class}#{method} <- {detail}");
            assert_eq!(binding.kind, LiftedHookKind::Standard);
            assert!(!binding.cancellable);
        }
    }

    #[test]
    fn allowlisted_field_points_lift_to_their_lifecycle_hook() {
        for (class, method, detail, want) in [
            (
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
                "Lnet/minecraft/world/entity/LivingEntity;invulnerableTime",
                StandardEventHook::EntityDamagePre,
            ),
            (
                "net/minecraft/server/level/ServerPlayerGameMode",
                "destroyBlock",
                "net/minecraft/server/level/ServerPlayerGameMode#level",
                StandardEventHook::BlockBreakPre,
            ),
            (
                "net.minecraft.world.item.BlockItem",
                "place",
                "Lnet/minecraft/world/item/BlockItem;level",
                StandardEventHook::BlockPlacePre,
            ),
        ] {
            let verdict = lift_mixin_sites(&[site(
                class,
                method,
                InjectPoint::Field(detail.to_string()),
            )]);
            assert_eq!(only_binding(&verdict).hook, want, "{class}#{method} <- {detail}");
        }
    }

    #[test]
    fn unlisted_or_malformed_injection_points_fail_closed() {
        for detail in [
            "Lnet/minecraft/world/entity/Entity;move",
            "net/minecraft/util/Mth;clamp",
            "Lnet/minecraft/x/Y;z",
            "net/minecraft/x/f",
            "",
            "Lnet/minecraft/world/entity/LivingEntity;",
            ";actuallyHurt",
        ] {
            let mut s = site(
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
                InjectPoint::Invoke(detail.to_string()),
            );
            s.cancellable = false;
            assert_eq!(
                only_unliftable(&lift_mixin_sites(&[s])),
                &UnliftableReason::UnsupportedInjectPoint,
                "INVOKE {detail:?}"
            );
        }
        // A field point outside the verified table (including a real but
        // unlisted vanilla field) stays fail-closed.
        for detail in [
            "Lnet/minecraft/world/entity/LivingEntity;health",
            "Lnet/minecraft/world/entity/LivingEntity;field_9999",
            "Lnet/minecraft/world/entity/Entity;onGround",
        ] {
            let s = site(
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
                InjectPoint::Field(detail.to_string()),
            );
            assert_eq!(
                only_unliftable(&lift_mixin_sites(&[s])),
                &UnliftableReason::UnsupportedInjectPoint,
                "FIELD {detail:?}"
            );
        }
        // An allowlisted point on the wrong target method is still unknown.
        let s = site(
            "net/minecraft/server/level/ServerLevel",
            "tick",
            InjectPoint::Invoke("Lnet/minecraft/world/food/FoodData;tick".to_string()),
        );
        assert_eq!(
            only_unliftable(&lift_mixin_sites(&[s])),
            &UnliftableReason::UnsupportedInjectPoint
        );
    }

    #[test]
    fn cancellable_body_internal_points_fail_closed() {
        // A body-internal injection cannot take the vanilla call back, so a
        // cancellable site there must never lift.
        let mut invoke = site(
            "net/minecraft/world/entity/LivingEntity",
            "hurt",
            InjectPoint::Invoke("Lnet/minecraft/world/entity/LivingEntity;actuallyHurt".to_string()),
        );
        invoke.cancellable = true;
        assert_eq!(
            only_unliftable(&lift_mixin_sites(&[invoke])),
            &UnliftableReason::NonCancellablePostHook
        );
        let mut field = site(
            "net/minecraft/world/entity/LivingEntity",
            "hurt",
            InjectPoint::Field("Lnet/minecraft/world/entity/LivingEntity;invulnerableTime".to_string()),
        );
        field.cancellable = true;
        assert_eq!(
            only_unliftable(&lift_mixin_sites(&[field])),
            &UnliftableReason::NonCancellablePostHook
        );
    }

    #[test]
    fn dynamic_hook_points_name_the_exact_injection_site() {
        let point = resolve_invoke_point(
            "net/minecraft/world/entity/LivingEntity",
            "hurt",
            "Lnet/minecraft/world/entity/LivingEntity;actuallyHurt",
        )
        .expect("allowlisted point resolves");
        assert_eq!(point.hook, StandardEventHook::EntityDamageApply);
        assert_eq!(point.target_class, "net/minecraft/world/entity/LivingEntity");
        assert_eq!(point.target_method, "hurt");
        assert_eq!(
            point.injection_point,
            "INVOKE(net/minecraft/world/entity/LivingEntity#actuallyHurt)"
        );
        assert!(point.to_string().contains("EntityDamageApply"));

        let field = resolve_field_point(
            "net/minecraft/server/level/ServerPlayerGameMode",
            "destroyBlock",
            "Lnet/minecraft/server/level/ServerPlayerGameMode;level",
        )
        .expect("allowlisted field point resolves");
        assert_eq!(field.hook, StandardEventHook::BlockBreakPre);
        assert!(field.injection_point.starts_with("FIELD("));

        assert!(resolve_invoke_point("net/minecraft/x/Y", "z", "Lnet/minecraft/x/Y;w").is_none());
        assert!(resolve_field_point("net/minecraft/x/Y", "z", "Lnet/minecraft/x/Y;w").is_none());
    }

    #[test]
    fn mob_register_goals_binds_the_goals_register_hook() {
        for at in [InjectPoint::Head, InjectPoint::Tail, InjectPoint::Return] {
            let verdict = lift_mixin_sites(&[site("net/minecraft/world/entity/Mob", "registerGoals", at)]);
            assert_eq!(
                only_binding(&verdict).hook,
                StandardEventHook::EntityGoalsRegister
            );
        }
    }

    // -------------------------------------------------------------------
    // Entity AI extraction
    // -------------------------------------------------------------------

    use crate::bytecode_subset_vm::testkit::{ClassAssembler, MethodSpec};
    use crate::bytecode_subset_vm::VmError;

    fn code(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    fn member(opcode: u8, index: u16) -> [u8; 3] {
        let [hi, lo] = index.to_be_bytes();
        [opcode, hi, lo]
    }

    fn ldc2_w(index: u16) -> [u8; 3] {
        member(0x14, index)
    }

    /// A synthetic entity class: `registerGoals()` adds a `FloatGoal` at
    /// priority 0 and a `MeleeAttackGoal` at priority 2 to the target
    /// selector; `createAttributes()` sets MAX_HEALTH 40 and
    /// MOVEMENT_SPEED 0.3.
    fn entity_fixture(with_tick: bool) -> Vec<u8> {
        let mut a = ClassAssembler::new("com/example/BossMob");
        let goal_selector = a.cp.field_ref(
            "com/example/BossMob",
            "goalSelector",
            "Lnet/minecraft/world/entity/ai/goal/GoalSelector;",
        );
        let target_selector = a.cp.field_ref(
            "com/example/BossMob",
            "targetSelector",
            "Lnet/minecraft/world/entity/ai/goal/GoalSelector;",
        );
        let float_goal = a
            .cp
            .class("net/minecraft/world/entity/ai/goal/FloatGoal");
        let melee_goal = a
            .cp
            .class("net/minecraft/world/entity/ai/goal/MeleeAttackGoal");
        let float_ctor = a.cp.method_ref(
            "net/minecraft/world/entity/ai/goal/FloatGoal",
            "<init>",
            "(Lnet/minecraft/world/entity/Mob;)V",
        );
        let melee_ctor = a.cp.method_ref(
            "net/minecraft/world/entity/ai/goal/MeleeAttackGoal",
            "<init>",
            "(Lnet/minecraft/world/entity/PathfinderMob;DZ)V",
        );
        let add_goal = a.cp.method_ref(
            "net/minecraft/world/entity/ai/goal/GoalSelector",
            "addGoal",
            "(ILnet/minecraft/world/entity/ai/goal/Goal;)V",
        );
        let create_attributes = a.cp.method_ref(
            "com/example/BossMob",
            "createMobAttributes",
            "()Lnet/minecraft/world/entity/ai/attributes/AttributeSupplier$Builder;",
        );
        let max_health = a.cp.field_ref(
            "net/minecraft/world/entity/ai/attributes/Attributes",
            "MAX_HEALTH",
            "Lnet/minecraft/core/Holder;",
        );
        let movement_speed = a.cp.field_ref(
            "net/minecraft/world/entity/ai/attributes/Attributes",
            "MOVEMENT_SPEED",
            "Lnet/minecraft/core/Holder;",
        );
        let builder_add = a.cp.method_ref(
            "net/minecraft/world/entity/ai/attributes/AttributeSupplier$Builder",
            "add",
            "(Lnet/minecraft/core/Holder;D)Lnet/minecraft/world/entity/ai/attributes/AttributeSupplier$Builder;",
        );
        let health = a.cp.double(40.0);
        let speed = a.cp.double(0.3);

        // aload_0; getfield goalSelector; bipush 0; new FloatGoal; dup;
        // aload_0; invokespecial FloatGoal.<init>; invokevirtual addGoal
        let register = code(&[
            &[0x2A],
            &member(0xB4, goal_selector),
            &[0x10, 0],
            &member(0xBB, float_goal),
            &[0x59],
            &[0x2A],
            &member(0xB7, float_ctor),
            &member(0xB6, add_goal),
            // aload_0; getfield targetSelector; bipush 2; new
            // MeleeAttackGoal; dup; aload_0; ldc2_w 0.3; iconst_1;
            // invokespecial MeleeAttackGoal.<init>; invokevirtual addGoal
            &[0x2A],
            &member(0xB4, target_selector),
            &[0x10, 2],
            &member(0xBB, melee_goal),
            &[0x59],
            &[0x2A],
            &ldc2_w(speed),
            &[0x04],
            &member(0xB7, melee_ctor),
            &member(0xB6, add_goal),
            &[0xB1],
        ]);
        // invokestatic createMobAttributes; getstatic MAX_HEALTH;
        // ldc2_w 40.0; invokevirtual add; getstatic MOVEMENT_SPEED;
        // ldc2_w 0.3; invokevirtual add; areturn
        let attributes = code(&[
            &member(0xB8, create_attributes),
            &member(0xB2, max_health),
            &ldc2_w(health),
            &member(0xB6, builder_add),
            &member(0xB2, movement_speed),
            &ldc2_w(speed),
            &member(0xB6, builder_add),
            &[0xB0],
        ]);
        let mut methods = vec![
            MethodSpec::new("registerGoals", "()V", 6, 1, register),
            MethodSpec::static_method(
                "createMobAttributes",
                "()Lnet/minecraft/world/entity/ai/attributes/AttributeSupplier$Builder;",
                4,
                0,
                attributes,
            ),
        ];
        if with_tick {
            methods.push(MethodSpec::new("tick", "()V", 1, 1, vec![0xB1]));
        }
        a.finish(&methods)
    }

    #[test]
    fn extract_entity_ai_spec_reads_goals_and_attributes() {
        let spec = extract_entity_ai_spec(&entity_fixture(false)).expect("class parses");
        assert_eq!(spec.class_name, "com/example/BossMob");
        assert_eq!(spec.super_class, "java/lang/Object");
        assert_eq!(
            spec.goals,
            vec![
                ExtractedGoalEntry {
                    selector: GoalSelectorKind::Goal,
                    priority: 0,
                    goal_class: "net/minecraft/world/entity/ai/goal/FloatGoal".to_string(),
                },
                ExtractedGoalEntry {
                    selector: GoalSelectorKind::Target,
                    priority: 2,
                    goal_class: "net/minecraft/world/entity/ai/goal/MeleeAttackGoal".to_string(),
                },
            ]
        );
        assert_eq!(
            spec.attributes,
            vec![
                ExtractedEntityAttribute {
                    attribute_name: "MAX_HEALTH".to_string(),
                    base_value: 40.0,
                },
                ExtractedEntityAttribute {
                    attribute_name: "MOVEMENT_SPEED".to_string(),
                    base_value: 0.3,
                },
            ]
        );
        assert!(!spec.has_custom_tick_override);
        assert!(spec.fully_declarative);
    }

    #[test]
    fn extract_entity_ai_spec_records_a_custom_tick_override() {
        let spec = extract_entity_ai_spec(&entity_fixture(true)).expect("class parses");
        assert!(spec.has_custom_tick_override);
        // A tick override does not make the goal table non-declarative.
        assert!(spec.fully_declarative);
        assert_eq!(spec.goals.len(), 2);
    }

    #[test]
    fn extract_entity_ai_spec_marks_opaque_bodies_not_declarative() {
        // A reflective call inside `registerGoals` must degrade the spec
        // instead of being dropped silently.
        let mut a = ClassAssembler::new("com/example/ReflectiveMob");
        let invoke = a.cp.method_ref(
            "java/lang/reflect/Method",
            "invoke",
            "(Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;",
        );
        let register = code(&[
            &member(0xB8, invoke),
            &[0x57], // pop
            &[0xB1],
        ]);
        let bytes = a.finish(&[MethodSpec::new("registerGoals", "()V", 4, 1, register)]);
        let spec = extract_entity_ai_spec(&bytes).expect("class parses");
        assert!(spec.goals.is_empty());
        assert!(!spec.fully_declarative);

        // An `invokedynamic` (lambda) in the goal body is opaque too.
        let a = ClassAssembler::new("com/example/LambdaMob");
        let register = code(&[&[0xBA, 0, 0, 0, 0], &[0xB1]]);
        let bytes = a.finish(&[MethodSpec::new("registerGoals", "()V", 4, 1, register)]);
        let spec = extract_entity_ai_spec(&bytes).expect("class parses");
        assert!(!spec.fully_declarative);
    }

    #[test]
    fn extract_entity_ai_spec_rejects_non_class_input() {
        assert_eq!(
            extract_entity_ai_spec(b"not a class file").expect_err("must fail closed"),
            VmError::BadMagic
        );
    }

    // -------------------------------------------------------------------
    // Tier-2 (`BoundedJvmShim`) `@Accessor` (read/write) & `@Invoker`
    // (simple method forward) static lifting + fail-closed contracts
    // -------------------------------------------------------------------

    fn member_site(
        target_class: &str,
        target_method: &str,
        annotation: MixinAnnotationKind,
        handler_name: &str,
        handler_descriptor: &str,
    ) -> MixinSite {
        MixinSite {
            mixin_class: "com/example/mixin/MemberMixin".into(),
            target_class: target_class.into(),
            target_method: target_method.into(),
            annotation,
            at: None,
            cancellable: false,
            captures_locals: false,
            handler_name: handler_name.into(),
            handler_descriptor: handler_descriptor.into(),
        }
    }

    #[test]
    fn tier2_accessor_lifts_simple_reads_and_writes_to_bounded_jvm_shim() {
        let sites = vec![
            member_site(
                "net/minecraft/world/entity/Entity",
                "yRot",
                MixinAnnotationKind::Accessor,
                "getYRot",
                "()F",
            ),
            member_site(
                "net/minecraft/world/entity/Entity",
                "yRot",
                MixinAnnotationKind::Accessor,
                "setYRot",
                "(F)V",
            ),
            member_site(
                "net/minecraft/class_1297",
                "onGround",
                MixinAnnotationKind::Accessor,
                "my_mod$setOnGround",
                "(Z)V",
            ),
            member_site(
                "net/minecraft/world/entity/LivingEntity",
                "health",
                MixinAnnotationKind::Accessor,
                "my_mod$setHealth",
                "(F)V",
            ),
            member_site(
                "net/minecraft/world/entity/vehicle/MinecartFurnace",
                "fuel",
                MixinAnnotationKind::Accessor,
                "setFuel",
                "(I)V",
            ),
            member_site(
                "net/minecraft/world/item/ItemStack",
                "setCount",
                MixinAnnotationKind::Accessor,
                "setCount",
                "(I)V",
            ),
        ];

        let plan = lift_tier2_member_sites(&sites);
        assert!(plan.is_fully_lifted(), "rejected: {:?}", plan.rejected);
        assert_eq!(plan.tier(), crate::fallback::ExecutionTier::BoundedJvmShim);
        assert_eq!(plan.accessors.len(), 6);
        assert!(plan.invokers.is_empty());

        let summary: Vec<(&str, AccessorAccessKind, AccessorValueKind)> = plan
            .accessors
            .iter()
            .map(|b| (b.field.as_str(), b.access, b.value_kind))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("Entity#yRot", AccessorAccessKind::Read, AccessorValueKind::Float),
                ("Entity#yRot", AccessorAccessKind::Write, AccessorValueKind::Float),
                ("Entity#onGround", AccessorAccessKind::Write, AccessorValueKind::Int),
                ("LivingEntity#health", AccessorAccessKind::Write, AccessorValueKind::Float),
                ("MinecartFurnace#fuel", AccessorAccessKind::Write, AccessorValueKind::Int),
                ("ItemStack#count", AccessorAccessKind::Write, AccessorValueKind::Int),
            ]
        );
        assert!(plan
            .accessors
            .iter()
            .all(|b| b.tier == crate::fallback::ExecutionTier::BoundedJvmShim));
    }

    #[test]
    fn tier2_accessor_fails_closed_on_readonly_writes_unknown_fields_and_bad_signatures() {
        let mut captured = member_site(
            "net/minecraft/world/entity/Entity",
            "yRot",
            MixinAnnotationKind::Accessor,
            "setYRot",
            "(F)V",
        );
        captured.captures_locals = true;

        let sites = vec![
            // Read-only constant/registry/owner fields must not accept writes.
            member_site(
                "net/minecraft/SystemReport",
                "OPERATING_SYSTEM",
                MixinAnnotationKind::Accessor,
                "setOPERATING_SYSTEM",
                "(Ljava/lang/String;)V",
            ),
            member_site(
                "net/minecraft/core/MappedRegistry",
                "toId",
                MixinAnnotationKind::Accessor,
                "setToId",
                "(Ljava/lang/Object;)V",
            ),
            // Unknown field outside allowlist.
            member_site(
                "net/minecraft/world/entity/Entity",
                "unknownField",
                MixinAnnotationKind::Accessor,
                "setUnknownField",
                "(I)V",
            ),
            // Mismatched type (Int descriptor for Float field) and multi-arg setter.
            member_site(
                "net/minecraft/world/entity/Entity",
                "yRot",
                MixinAnnotationKind::Accessor,
                "setYRot",
                "(I)V",
            ),
            member_site(
                "net/minecraft/world/entity/Entity",
                "yRot",
                MixinAnnotationKind::Accessor,
                "setYRot",
                "(FF)V",
            ),
            // Forbidden host class parameter.
            member_site(
                "net/minecraft/world/effect/MobEffectInstance",
                "hiddenEffect",
                MixinAnnotationKind::Accessor,
                "setHiddenEffect",
                "(Ljava/lang/reflect/Method;)V",
            ),
            // Local capture fails closed to Tier 3.
            captured,
        ];

        let plan = lift_tier2_member_sites(&sites);
        assert!(!plan.is_fully_lifted());
        assert_eq!(plan.tier(), crate::fallback::ExecutionTier::RequiresFallback);
        assert!(plan.accessors.is_empty());

        let reasons: Vec<Tier2MemberRejection> =
            plan.rejected.iter().map(|(_, reason)| *reason).collect();
        assert_eq!(
            reasons,
            vec![
                Tier2MemberRejection::ReadOnlyFieldWrite,
                Tier2MemberRejection::ReadOnlyFieldWrite,
                Tier2MemberRejection::UnknownField,
                Tier2MemberRejection::OpaqueSignature,
                Tier2MemberRejection::OpaqueSignature,
                Tier2MemberRejection::OpaqueSignature,
                Tier2MemberRejection::CapturesLocals,
            ]
        );
    }

    #[test]
    fn tier2_invoker_lifts_simple_method_forwards_and_queries_to_bounded_jvm_shim() {
        let sites = vec![
            member_site(
                "net/minecraft/world/level/block/state/BlockBehaviour",
                "getShape",
                MixinAnnotationKind::Invoker,
                "create$callGetShape",
                "(Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/BlockGetter;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/phys/shapes/CollisionContext;)Lnet/minecraft/world/phys/shapes/VoxelShape;",
            ),
            member_site(
                "net/minecraft/world/entity/Entity",
                "setRot",
                MixinAnnotationKind::Invoker,
                "my_mod$invokeSetRot",
                "(FF)V",
            ),
            member_site(
                "net/minecraft/class_1297",
                "method_5636",
                MixinAnnotationKind::Invoker,
                "callSetRot",
                "(FF)V",
            ),
            member_site(
                "net/minecraft/world/entity/LivingEntity",
                "invokeHeal",
                MixinAnnotationKind::Invoker,
                "invokeHeal",
                "(F)V",
            ),
            member_site(
                "net/minecraft/world/entity/Entity",
                "extinguishFire",
                MixinAnnotationKind::Invoker,
                "callExtinguishFire",
                "()V",
            ),
        ];

        let plan = lift_tier2_member_sites(&sites);
        assert!(plan.is_fully_lifted(), "rejected: {:?}", plan.rejected);
        assert_eq!(plan.tier(), crate::fallback::ExecutionTier::BoundedJvmShim);
        assert_eq!(plan.invokers.len(), 5);

        let summary: Vec<(&str, bool)> = plan
            .invokers
            .iter()
            .map(|b| (b.method.as_str(), b.is_read_only))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("BlockBehaviour#getShape", true),
                ("Entity#setRot", false),
                ("Entity#setRot", false),
                ("LivingEntity#heal", false),
                ("Entity#extinguishFire", false),
            ]
        );
    }

    #[test]
    fn tier2_invoker_fails_closed_on_constructors_destructive_methods_and_captures() {
        let mut captured = member_site(
            "net/minecraft/world/entity/Entity",
            "setRot",
            MixinAnnotationKind::Invoker,
            "invokeSetRot",
            "(FF)V",
        );
        captured.captures_locals = true;

        let sites = vec![
            member_site(
                "net/minecraft/world/entity/item/FallingBlockEntity",
                "<init>",
                MixinAnnotationKind::Invoker,
                "create$init",
                "()Lnet/minecraft/world/entity/item/FallingBlockEntity;",
            ),
            member_site(
                "net/minecraft/world/entity/Entity",
                "discard",
                MixinAnnotationKind::Invoker,
                "callDiscard",
                "()V",
            ),
            member_site(
                "net/minecraft/world/entity/LivingEntity",
                "spawnItemParticles",
                MixinAnnotationKind::Invoker,
                "invokeSpawnItemParticles",
                "(Lnet/minecraft/world/item/ItemStack;I)V",
            ),
            member_site(
                "net/minecraft/world/entity/Entity",
                "setRot",
                MixinAnnotationKind::Invoker,
                "invokeSetRot",
                "(Ljava/lang/Runtime;)V",
            ),
            captured,
        ];

        let plan = lift_tier2_member_sites(&sites);
        assert!(!plan.is_fully_lifted());
        assert_eq!(plan.tier(), crate::fallback::ExecutionTier::RequiresFallback);
        assert!(plan.invokers.is_empty());

        let reasons: Vec<Tier2MemberRejection> =
            plan.rejected.iter().map(|(_, reason)| *reason).collect();
        assert_eq!(
            reasons,
            vec![
                Tier2MemberRejection::ConstructorTarget,
                Tier2MemberRejection::UnknownMethod,
                Tier2MemberRejection::UnknownMethod,
                Tier2MemberRejection::OpaqueSignature,
                Tier2MemberRejection::CapturesLocals,
            ]
        );
    }

    #[test]
    fn tier2_member_bytecode_verification_rejects_unsupported_opcodes_and_forbidden_hosts() {
        // Abstract Mixin interface method (empty code) and straight-line field
        // put/get or method forward pass verification.
        assert_eq!(
            verify_simple_member_bytecode(&[]),
            MemberBytecodeVerdict::SimpleProxy
        );
        // aload_0; fload_1; putfield #1; return
        assert_eq!(
            verify_simple_member_bytecode(&[0x2A, 0x23, 0xB5, 0x00, 0x01, 0xB1]),
            MemberBytecodeVerdict::SimpleProxy
        );
        // invokedynamic (0xBA) and conditional branch (ifeq 0x99) fail closed.
        assert_eq!(
            verify_simple_member_bytecode(&[0xBA, 0x00, 0x01, 0x00, 0x00, 0xB1]),
            MemberBytecodeVerdict::UnsupportedOpcode(0xBA)
        );
        assert_eq!(
            verify_simple_member_bytecode(&[0x1B, 0x99, 0x00, 0x03, 0xB1]),
            MemberBytecodeVerdict::UnsupportedOpcode(0x99)
        );

        // Class-level verification rejects forbidden host calls.
        let mut asm = ClassAssembler::new("com/example/mixin/BadProxy");
        let reflect_invoke = asm.cp.method_ref(
            "java/lang/reflect/Method",
            "invoke",
            "(Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;",
        );
        let bad_body = code(&[&[0x2A], &member(0xB6, reflect_invoke), &[0x57, 0xB1]]);
        let bad_class = asm.finish(&[MethodSpec::new("setYRot", "(F)V", 2, 2, bad_body)]);
        assert_eq!(
            verify_class_member_bytecode(&bad_class, "setYRot", "(F)V"),
            MemberBytecodeVerdict::ForbiddenHostReference
        );

        // Integrating bytecode checks into `lift_tier2_member_sites_with_bytecode`
        // keeps sites with unsupported opcodes at Tier 3.
        let setter = member_site(
            "net/minecraft/world/entity/Entity",
            "yRot",
            MixinAnnotationKind::Accessor,
            "setYRot",
            "(F)V",
        );
        let mut bytecode = std::collections::BTreeMap::new();
        bytecode.insert(
            (setter.mixin_class.clone(), setter.handler_name.clone()),
            vec![0xBA, 0x00, 0x01, 0x00, 0x00, 0xB1],
        );
        let plan = lift_tier2_member_sites_with_bytecode(
            &[setter],
            &TinyV2MappingTable::default(),
            &bytecode,
        );
        assert!(!plan.is_fully_lifted());
        assert_eq!(plan.tier(), crate::fallback::ExecutionTier::RequiresFallback);
        assert_eq!(plan.rejected.len(), 1);
        assert_eq!(plan.rejected[0].1, Tier2MemberRejection::UnsupportedBytecode);
    }

    #[test]
    fn tier2_mixed_plan_fails_closed_when_any_site_is_rejected() {
        let good_accessor = member_site(
            "net/minecraft/world/entity/Entity",
            "yRot",
            MixinAnnotationKind::Accessor,
            "setYRot",
            "(F)V",
        );
        let good_invoker = member_site(
            "net/minecraft/world/entity/Entity",
            "setRot",
            MixinAnnotationKind::Invoker,
            "invokeSetRot",
            "(FF)V",
        );
        let bad_invoker = member_site(
            "net/minecraft/world/entity/Entity",
            "kill",
            MixinAnnotationKind::Invoker,
            "invokeKill",
            "()V",
        );

        let all_good = lift_tier2_member_sites(&[good_accessor.clone(), good_invoker.clone()]);
        assert!(all_good.is_fully_lifted());
        assert_eq!(
            all_good.tier(),
            crate::fallback::ExecutionTier::BoundedJvmShim
        );

        let mixed = lift_tier2_member_sites(&[good_accessor, good_invoker, bad_invoker]);
        assert!(!mixed.is_fully_lifted());
        assert_eq!(mixed.accessors.len(), 1);
        assert_eq!(mixed.invokers.len(), 1);
        assert_eq!(mixed.rejected.len(), 1);
        assert_eq!(
            mixed.tier(),
            crate::fallback::ExecutionTier::RequiresFallback
        );
    }
}
