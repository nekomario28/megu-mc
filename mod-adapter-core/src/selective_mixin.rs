// SPDX-License-Identifier: LGPL-3.0-or-later

//! Selective Trap-to-JVM Mixin Hook Bitset (`MixinHookMask`) foundation.
//!
//! Pure vanilla hot paths pay a single relaxed atomic load (~0.3 ns) against a
//! 64-bit [`MixinHookMask`] bitset with zero locks and zero allocations: when
//! bit `site as u8` is `0`, execution stays on the native Rust fast path; when
//! a loaded mod hooks a concrete [`VanillaMixinSite`], only that site traps
//! selectively to the JVM shim.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::intermediary_map::TinyV2MappingTable;
use crate::mixin_lifter::{InjectPoint, MixinAnnotationKind, MixinMemberKind, MixinSite};

/// Canonical high-frequency server Mixin sites mapped to bit positions `0..64`
/// inside [`MixinHookMask`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum VanillaMixinSite {
    ServerTickPre = 0,
    ServerTickPost = 1,
    BlockBreak = 2,
    BlockPlace = 3,
    BlockRandomTick = 4,
    BlockNeighborChanged = 5,
    LivingDamage = 6,
    LivingDeath = 7,
    LivingTick = 8,
    PlayerJoin = 9,
    PlayerLeave = 10,
    PlayerAttack = 11,
    PlayerInteractBlock = 12,
    PlayerInteractEntity = 13,
    ServerChat = 14,
    ChunkLoad = 15,
    ChunkSave = 16,
    ChunkGenerate = 17,
    MobSpawn = 18,
    FluidTick = 19,
    RedstoneUpdate = 20,
    ExplosionDetonate = 21,
    ProjectileImpact = 22,
    ContainerClick = 23,
    CommandExecute = 24,
    CustomPayload = 25,
}

impl VanillaMixinSite {
    /// Complete list of all canonical selective-trap sites in bit order.
    pub const ALL: &'static [Self] = &[
        Self::ServerTickPre,
        Self::ServerTickPost,
        Self::BlockBreak,
        Self::BlockPlace,
        Self::BlockRandomTick,
        Self::BlockNeighborChanged,
        Self::LivingDamage,
        Self::LivingDeath,
        Self::LivingTick,
        Self::PlayerJoin,
        Self::PlayerLeave,
        Self::PlayerAttack,
        Self::PlayerInteractBlock,
        Self::PlayerInteractEntity,
        Self::ServerChat,
        Self::ChunkLoad,
        Self::ChunkSave,
        Self::ChunkGenerate,
        Self::MobSpawn,
        Self::FluidTick,
        Self::RedstoneUpdate,
        Self::ExplosionDetonate,
        Self::ProjectileImpact,
        Self::ContainerClick,
        Self::CommandExecute,
        Self::CustomPayload,
    ];

    /// Bit position (`0..64`) in [`MixinHookMask`].
    #[inline(always)]
    pub const fn bit_index(self) -> u8 {
        self as u8
    }

    /// Single-bit mask (`1u64 << bit_index`) for this site.
    #[inline(always)]
    pub const fn bit(self) -> u64 {
        1u64 << (self as u8)
    }

    /// Stable diagnostic name for this site.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ServerTickPre => "server_tick_pre",
            Self::ServerTickPost => "server_tick_post",
            Self::BlockBreak => "block_break",
            Self::BlockPlace => "block_place",
            Self::BlockRandomTick => "block_random_tick",
            Self::BlockNeighborChanged => "block_neighbor_changed",
            Self::LivingDamage => "living_damage",
            Self::LivingDeath => "living_death",
            Self::LivingTick => "living_tick",
            Self::PlayerJoin => "player_join",
            Self::PlayerLeave => "player_leave",
            Self::PlayerAttack => "player_attack",
            Self::PlayerInteractBlock => "player_interact_block",
            Self::PlayerInteractEntity => "player_interact_entity",
            Self::ServerChat => "server_chat",
            Self::ChunkLoad => "chunk_load",
            Self::ChunkSave => "chunk_save",
            Self::ChunkGenerate => "chunk_generate",
            Self::MobSpawn => "mob_spawn",
            Self::FluidTick => "fluid_tick",
            Self::RedstoneUpdate => "redstone_update",
            Self::ExplosionDetonate => "explosion_detonate",
            Self::ProjectileImpact => "projectile_impact",
            Self::ContainerClick => "container_click",
            Self::CommandExecute => "command_execute",
            Self::CustomPayload => "custom_payload",
        }
    }

    /// Map a Mojang or Fabric Intermediary `(class_name, method_name)` target
    /// to its canonical [`VanillaMixinSite`] using the built-in anchor table.
    ///
    /// Accepts dot (`net.minecraft...`), slash (`net/minecraft/...`), and JVM
    /// descriptor (`Lnet/minecraft/...;`) class spellings, as well as optional
    /// method descriptor suffixes (`method(I)V`).
    pub fn from_mojang_target(class_name: &str, method_name: &str) -> Option<Self> {
        let default_mappings = TinyV2MappingTable::default();
        Self::from_target_with_mappings(class_name, method_name, &default_mappings)
    }

    /// Map a `(class_name, method_name)` target using an explicit
    /// [`TinyV2MappingTable`] (which also falls back to built-in Intermediary
    /// anchors).
    pub fn from_target_with_mappings(
        class_name: &str,
        method_name: &str,
        mappings: &TinyV2MappingTable,
    ) -> Option<Self> {
        let bare_method = strip_method_descriptor(method_name);
        let (canonical_class, canonical_method) =
            mappings.canonical_target(class_name, bare_method);
        map_canonical_target(canonical_class.as_ref(), canonical_method)
    }
}

/// Strip an optional JVM method descriptor suffix (`foo(II)V` → `foo`).
fn strip_method_descriptor(method_name: &str) -> &str {
    let trimmed = method_name.trim();
    match trimmed.find('(') {
        Some(idx) => trimmed[..idx].trim(),
        None => trimmed,
    }
}

/// Map normalized internal Mojang class and method names to a [`VanillaMixinSite`].
fn map_canonical_target(class: &str, method: &str) -> Option<VanillaMixinSite> {
    match (class, method) {
        ("net/minecraft/server/MinecraftServer", "tickServer" | "tickChildren")
        | ("net/minecraft/server/level/ServerLevel", "tick") => {
            Some(VanillaMixinSite::ServerTickPre)
        }
        ("net/minecraft/server/MinecraftServer", "tickServerPost") => {
            Some(VanillaMixinSite::ServerTickPost)
        }
        ("net/minecraft/server/level/ServerPlayerGameMode", "destroyBlock" | "tryBreakBlock") => {
            Some(VanillaMixinSite::BlockBreak)
        }
        ("net/minecraft/world/item/BlockItem", "place" | "placeBlock") => {
            Some(VanillaMixinSite::BlockPlace)
        }
        (
            "net/minecraft/world/level/block/state/BlockBehaviour"
            | "net/minecraft/world/level/block/state/BlockBehaviour$BlockStateBase",
            "randomTick",
        ) => Some(VanillaMixinSite::BlockRandomTick),
        (
            "net/minecraft/world/level/block/state/BlockBehaviour"
            | "net/minecraft/world/level/block/state/BlockBehaviour$BlockStateBase",
            "neighborChanged" | "handleNeighborChanged" | "updateShape",
        ) => Some(VanillaMixinSite::BlockNeighborChanged),
        ("net/minecraft/world/entity/LivingEntity", "hurt" | "actuallyHurt" | "damage") => {
            Some(VanillaMixinSite::LivingDamage)
        }
        ("net/minecraft/world/entity/LivingEntity", "die") => Some(VanillaMixinSite::LivingDeath),
        ("net/minecraft/world/entity/LivingEntity", "tick" | "baseTick" | "aiStep") => {
            Some(VanillaMixinSite::LivingTick)
        }
        ("net/minecraft/server/players/PlayerList", "placeNewPlayer" | "onPlayerConnect") => {
            Some(VanillaMixinSite::PlayerJoin)
        }
        ("net/minecraft/server/players/PlayerList", "remove") => {
            Some(VanillaMixinSite::PlayerLeave)
        }
        (
            "net/minecraft/world/entity/player/Player" | "net/minecraft/server/level/ServerPlayer",
            "attack",
        ) => Some(VanillaMixinSite::PlayerAttack),
        (
            "net/minecraft/server/level/ServerPlayerGameMode"
            | "net/minecraft/world/level/block/state/BlockBehaviour"
            | "net/minecraft/world/level/block/state/BlockBehaviour$BlockStateBase",
            "useItemOn" | "useWithoutItem" | "onUse" | "onUseWithItem",
        )
        | ("net/minecraft/world/item/Item", "useOn" | "useOnBlock") => {
            Some(VanillaMixinSite::PlayerInteractBlock)
        }
        (
            "net/minecraft/world/entity/player/Player" | "net/minecraft/server/level/ServerPlayer",
            "interactOn",
        )
        | ("net/minecraft/world/entity/Entity", "interact") => {
            Some(VanillaMixinSite::PlayerInteractEntity)
        }
        (
            "net/minecraft/server/network/ServerGamePacketListenerImpl",
            "handleChat" | "broadcastChatMessage" | "onChatMessage",
        ) => Some(VanillaMixinSite::ServerChat),
        ("net/minecraft/server/level/ChunkMap", "scheduleChunkLoad" | "readChunk")
        | ("net/minecraft/world/level/chunk/storage/ChunkSerializer", "read") => {
            Some(VanillaMixinSite::ChunkLoad)
        }
        ("net/minecraft/server/level/ChunkMap", "save")
        | ("net/minecraft/world/level/chunk/storage/ChunkSerializer", "write") => {
            Some(VanillaMixinSite::ChunkSave)
        }
        (
            "net/minecraft/world/level/chunk/ChunkGenerator",
            "fillFromNoise" | "buildSurface" | "applyBiomeDecoration" | "createStructures",
        ) => Some(VanillaMixinSite::ChunkGenerate),
        (
            "net/minecraft/world/level/NaturalSpawner",
            "spawnCategoryForPosition" | "spawnForChunk",
        )
        | ("net/minecraft/server/level/ServerLevel", "addFreshEntity") => {
            Some(VanillaMixinSite::MobSpawn)
        }
        (
            "net/minecraft/world/level/material/FlowingFluid"
            | "net/minecraft/world/level/material/FluidState",
            "tick",
        ) => Some(VanillaMixinSite::FluidTick),
        (
            "net/minecraft/world/level/block/RedStoneWireBlock",
            "updatePowerStrength" | "getSignal",
        )
        | ("net/minecraft/world/level/Level", "updateNeighborsAt") => {
            Some(VanillaMixinSite::RedstoneUpdate)
        }
        ("net/minecraft/world/level/Explosion", "explode" | "finalizeExplosion") => {
            Some(VanillaMixinSite::ExplosionDetonate)
        }
        (
            "net/minecraft/world/entity/projectile/Projectile",
            "onHit" | "onHitEntity" | "onHitBlock",
        ) => Some(VanillaMixinSite::ProjectileImpact),
        ("net/minecraft/world/inventory/AbstractContainerMenu", "clicked" | "doClick")
        | ("net/minecraft/server/network/ServerGamePacketListenerImpl", "handleContainerClick") => {
            Some(VanillaMixinSite::ContainerClick)
        }
        ("net/minecraft/commands/Commands", "performCommand" | "performPrefixedCommand") => {
            Some(VanillaMixinSite::CommandExecute)
        }
        (
            "net/minecraft/server/network/ServerCommonPacketListenerImpl"
            | "net/minecraft/server/network/ServerGamePacketListenerImpl",
            "handleCustomPayload",
        ) => Some(VanillaMixinSite::CustomPayload),
        _ => None,
    }
}

/// Zero-overhead atomic bitmask tracking which [`VanillaMixinSite`]s have an
/// active Mixin hook registered.
///
/// With zero mods hooked, every hot-path check compiles to a single relaxed
/// `AtomicU64` load and bit test (~0.3 ns), zero locks, zero allocations.
#[derive(Debug, Default)]
pub struct MixinHookMask(AtomicU64);

/// Alias for [`MixinHookMask`] used at server-wide hook-registry call sites.
pub type MixinHookRegistry = MixinHookMask;

impl MixinHookMask {
    /// Create an empty mask with zero hooked sites (pure vanilla fast path).
    pub const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    /// Mark `site` as hooked.
    pub fn register_site(&self, site: VanillaMixinSite) {
        self.0.fetch_or(site.bit(), Ordering::Relaxed);
    }

    /// Resolve `(class_name, method_name)` and register its bit if recognized.
    pub fn register_mojang_target(
        &self,
        class_name: &str,
        method_name: &str,
    ) -> Option<VanillaMixinSite> {
        let site = VanillaMixinSite::from_mojang_target(class_name, method_name)?;
        self.register_site(site);
        Some(site)
    }

    /// Fast-path check: returns `true` iff `site` is hooked.
    #[inline(always)]
    pub fn is_hooked(&self, site: VanillaMixinSite) -> bool {
        (self.0.load(Ordering::Relaxed) & site.bit()) != 0
    }

    /// Fast-path check: returns `true` iff at least one site is hooked.
    #[inline(always)]
    pub fn any_hooked(&self) -> bool {
        self.0.load(Ordering::Relaxed) != 0
    }

    /// Number of distinct hooked sites currently active.
    pub fn hooked_count(&self) -> u32 {
        self.0.load(Ordering::Relaxed).count_ones()
    }

    /// Raw bitmask snapshot.
    #[inline(always)]
    pub fn raw_bits(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    /// Clear every registered hook bit, restoring the pure vanilla fast path.
    pub fn reset(&self) {
        self.0.store(0, Ordering::Relaxed);
    }
}

/// Per-target dispatch verdict produced by [`MixinDispatchPlanBuilder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MixinDispatchDecision {
    /// Stays on the zero-cost native Rust fast path (non-mutating declaration
    /// or unhooked site).
    FastRustNative,
    /// Traps selectively to the JVM shim only when this vanilla site executes.
    SelectiveJvmTrap(VanillaMixinSite),
    /// Fail-closed diagnostic: target or annotation cannot be mapped safely.
    UnsupportedTarget(String),
}

/// Recorded classification for a single parsed [`MixinSite`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixinDispatchEntry {
    pub mixin_class: String,
    pub target_class: String,
    pub target_method: String,
    pub annotation: MixinAnnotationKind,
    pub decision: MixinDispatchDecision,
}

/// Immutable selective-dispatch plan built from a mod set's parsed [`MixinSite`]s.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MixinDispatchPlan {
    entries: Vec<MixinDispatchEntry>,
    mask_bits: u64,
}

impl MixinDispatchPlan {
    /// Start building a new selective-dispatch plan.
    pub fn builder() -> MixinDispatchPlanBuilder {
        MixinDispatchPlanBuilder::new()
    }

    /// Every classified Mixin entry in ingestion order.
    pub fn entries(&self) -> &[MixinDispatchEntry] {
        &self.entries
    }

    /// Bitmask of all [`VanillaMixinSite`]s requiring selective JVM traps.
    pub const fn mask_bits(&self) -> u64 {
        self.mask_bits
    }

    /// Populate `mask` with every [`VanillaMixinSite`] required by this plan.
    pub fn apply_to_mask(&self, mask: &MixinHookMask) {
        mask.0.fetch_or(self.mask_bits, Ordering::Relaxed);
    }

    /// Query the runtime dispatch mode for a specific vanilla site under this plan.
    pub const fn dispatch_for_site(&self, site: VanillaMixinSite) -> MixinDispatchDecision {
        if (self.mask_bits & site.bit()) != 0 {
            MixinDispatchDecision::SelectiveJvmTrap(site)
        } else {
            MixinDispatchDecision::FastRustNative
        }
    }

    /// All fail-closed unsupported entries with diagnostics.
    pub fn unsupported_entries(&self) -> Vec<&MixinDispatchEntry> {
        self.entries
            .iter()
            .filter(|entry| matches!(entry.decision, MixinDispatchDecision::UnsupportedTarget(_)))
            .collect()
    }

    /// Returns `true` when zero entries failed closed as [`MixinDispatchDecision::UnsupportedTarget`].
    pub fn is_fully_supported(&self) -> bool {
        self.entries
            .iter()
            .all(|entry| !matches!(entry.decision, MixinDispatchDecision::UnsupportedTarget(_)))
    }

    /// Count of distinct [`VanillaMixinSite`]s that require a selective JVM trap.
    pub const fn trapped_site_count(&self) -> u32 {
        self.mask_bits.count_ones()
    }
}

/// Builder that ingests parsed [`MixinSite`]s and classifies each into
/// [`MixinDispatchDecision::FastRustNative`],
/// [`MixinDispatchDecision::SelectiveJvmTrap`], or
/// [`MixinDispatchDecision::UnsupportedTarget`].
#[derive(Clone, Debug, Default)]
pub struct MixinDispatchPlanBuilder {
    mappings: TinyV2MappingTable,
    entries: Vec<MixinDispatchEntry>,
    mask_bits: u64,
}

impl MixinDispatchPlanBuilder {
    /// Create a builder backed by the built-in Intermediary/Mojang anchor table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach a parsed Tiny v2 mapping table for Fabric Intermediary resolution.
    pub fn with_mappings(mut self, mappings: TinyV2MappingTable) -> Self {
        self.mappings = mappings;
        self
    }

    /// Ingest and classify a single parsed [`MixinSite`].
    pub fn add_site(&mut self, site: &MixinSite) -> &mut Self {
        let decision = self.classify_site(site);
        if let MixinDispatchDecision::SelectiveJvmTrap(vanilla_site) = decision {
            self.mask_bits |= vanilla_site.bit();
        }
        self.entries.push(MixinDispatchEntry {
            mixin_class: site.mixin_class.clone(),
            target_class: site.target_class.clone(),
            target_method: site.target_method.clone(),
            annotation: site.annotation.clone(),
            decision,
        });
        self
    }

    /// Ingest and classify a batch of parsed [`MixinSite`]s.
    pub fn add_sites<'a>(&mut self, sites: impl IntoIterator<Item = &'a MixinSite>) -> &mut Self {
        for site in sites {
            self.add_site(site);
        }
        self
    }

    /// Finalize the [`MixinDispatchPlan`].
    pub fn build(self) -> MixinDispatchPlan {
        MixinDispatchPlan {
            entries: self.entries,
            mask_bits: self.mask_bits,
        }
    }

    fn classify_site(&self, site: &MixinSite) -> MixinDispatchDecision {
        if site.annotation.member_kind() == MixinMemberKind::Declaration {
            return MixinDispatchDecision::FastRustNative;
        }
        match &site.annotation {
            MixinAnnotationKind::Inject
            | MixinAnnotationKind::Redirect
            | MixinAnnotationKind::ModifyArg
            | MixinAnnotationKind::ModifyVariable
            | MixinAnnotationKind::Overwrite
            | MixinAnnotationKind::ModifyConstant
            | MixinAnnotationKind::ModifyReturnValue => {
                match VanillaMixinSite::from_target_with_mappings(
                    &site.target_class,
                    &site.target_method,
                    &self.mappings,
                ) {
                    Some(mut vanilla_site) => {
                        if vanilla_site == VanillaMixinSite::ServerTickPre
                            && matches!(site.at, Some(InjectPoint::Tail | InjectPoint::Return))
                        {
                            vanilla_site = VanillaMixinSite::ServerTickPost;
                        }
                        MixinDispatchDecision::SelectiveJvmTrap(vanilla_site)
                    }
                    None => MixinDispatchDecision::UnsupportedTarget(format!(
                        "unmapped {} target {}#{}",
                        site.annotation, site.target_class, site.target_method
                    )),
                }
            }
            MixinAnnotationKind::Accessor
            | MixinAnnotationKind::Invoker
            | MixinAnnotationKind::Unknown(_) => MixinDispatchDecision::UnsupportedTarget(format!(
                "unsupported mixin annotation {} on {}#{}",
                site.annotation, site.target_class, site.target_method
            )),
            MixinAnnotationKind::Shadow | MixinAnnotationKind::Unique => {
                MixinDispatchDecision::FastRustNative
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_site(
        target_class: &str,
        target_method: &str,
        annotation: MixinAnnotationKind,
        at: Option<InjectPoint>,
    ) -> MixinSite {
        MixinSite {
            mixin_class: "com/example/ExampleMixin".to_string(),
            target_class: target_class.to_string(),
            target_method: target_method.to_string(),
            annotation,
            at,
            cancellable: false,
            captures_locals: false,
            handler_name: "onHook".to_string(),
            handler_descriptor: "()V".to_string(),
        }
    }

    #[test]
    fn vanilla_mixin_sites_have_unique_valid_bits() {
        let mut combined = 0u64;
        for &site in VanillaMixinSite::ALL {
            assert!(site.bit_index() < 64);
            let bit = site.bit();
            assert_eq!(combined & bit, 0, "duplicate bit for {}", site.as_str());
            combined |= bit;
        }
        assert_eq!(combined.count_ones() as usize, VanillaMixinSite::ALL.len());
    }

    #[test]
    fn from_mojang_target_maps_mojang_and_intermediary_targets() {
        assert_eq!(
            VanillaMixinSite::from_mojang_target(
                "net.minecraft.server.MinecraftServer",
                "tickServer"
            ),
            Some(VanillaMixinSite::ServerTickPre)
        );
        assert_eq!(
            VanillaMixinSite::from_mojang_target(
                "net/minecraft/server/level/ServerPlayerGameMode",
                "destroyBlock(Lnet/minecraft/core/BlockPos;)Z"
            ),
            Some(VanillaMixinSite::BlockBreak)
        );
        assert_eq!(
            VanillaMixinSite::from_mojang_target(
                "Lnet/minecraft/world/entity/LivingEntity;",
                "hurt"
            ),
            Some(VanillaMixinSite::LivingDamage)
        );
        // Fabric Intermediary class + method anchors via TinyV2MappingTable.
        assert_eq!(
            VanillaMixinSite::from_mojang_target("net/minecraft/class_1309", "method_5643"),
            Some(VanillaMixinSite::LivingDamage)
        );
        assert_eq!(
            VanillaMixinSite::from_mojang_target("net/minecraft/class_3225", "method_14266"),
            Some(VanillaMixinSite::BlockBreak)
        );
        assert_eq!(
            VanillaMixinSite::from_mojang_target("net/minecraft/class_3324", "method_14570"),
            Some(VanillaMixinSite::PlayerJoin)
        );
        assert_eq!(
            VanillaMixinSite::from_mojang_target("net/minecraft/class_3244", "method_12048"),
            Some(VanillaMixinSite::ServerChat)
        );
        assert_eq!(
            VanillaMixinSite::from_mojang_target(
                "net/minecraft/world/level/Explosion",
                "finalizeExplosion"
            ),
            Some(VanillaMixinSite::ExplosionDetonate)
        );
        assert_eq!(
            VanillaMixinSite::from_mojang_target(
                "net/minecraft/server/network/ServerCommonPacketListenerImpl",
                "handleCustomPayload"
            ),
            Some(VanillaMixinSite::CustomPayload)
        );
        assert_eq!(
            VanillaMixinSite::from_mojang_target("com/unknown/ModClass", "mysteryMethod"),
            None
        );
    }

    #[test]
    fn mixin_hook_mask_zero_cost_and_bit_operations() {
        let mask = MixinHookMask::new();
        assert!(!mask.any_hooked());
        assert_eq!(mask.hooked_count(), 0);
        assert_eq!(mask.raw_bits(), 0);
        assert!(!mask.is_hooked(VanillaMixinSite::BlockBreak));

        mask.register_site(VanillaMixinSite::BlockBreak);
        assert!(mask.any_hooked());
        assert!(mask.is_hooked(VanillaMixinSite::BlockBreak));
        assert!(!mask.is_hooked(VanillaMixinSite::BlockPlace));
        assert_eq!(mask.hooked_count(), 1);

        let registered =
            mask.register_mojang_target("net.minecraft.world.entity.LivingEntity", "die");
        assert_eq!(registered, Some(VanillaMixinSite::LivingDeath));
        assert!(mask.is_hooked(VanillaMixinSite::LivingDeath));
        assert_eq!(mask.hooked_count(), 2);

        // Unmapped target does not mutate the bitmask.
        assert_eq!(
            mask.register_mojang_target("net.minecraft.client.Minecraft", "runTick"),
            None
        );
        assert_eq!(mask.hooked_count(), 2);

        mask.reset();
        assert!(!mask.any_hooked());
        assert_eq!(mask.hooked_count(), 0);
    }

    #[test]
    fn dispatch_plan_classifies_all_mixin_kinds_and_fails_closed() {
        let sites = [
            mk_site(
                "net/minecraft/server/MinecraftServer",
                "tickServer",
                MixinAnnotationKind::Inject,
                Some(InjectPoint::Tail),
            ),
            mk_site(
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
                MixinAnnotationKind::Redirect,
                Some(InjectPoint::Invoke("calc".to_string())),
            ),
            mk_site(
                "net/minecraft/world/level/Explosion",
                "explode",
                MixinAnnotationKind::ModifyArg,
                None,
            ),
            mk_site(
                "net/minecraft/world/level/material/FlowingFluid",
                "tick",
                MixinAnnotationKind::ModifyVariable,
                None,
            ),
            mk_site(
                "net/minecraft/commands/Commands",
                "performPrefixedCommand",
                MixinAnnotationKind::Overwrite,
                None,
            ),
            mk_site(
                "net/minecraft/world/entity/LivingEntity",
                "health",
                MixinAnnotationKind::Shadow,
                None,
            ),
            mk_site(
                "net/minecraft/client/renderer/LevelRenderer",
                "renderLevel",
                MixinAnnotationKind::Inject,
                Some(InjectPoint::Head),
            ),
        ];

        let mut builder = MixinDispatchPlan::builder();
        builder.add_sites(&sites);
        let plan = builder.build();

        assert!(!plan.is_fully_supported());
        assert_eq!(plan.trapped_site_count(), 5);
        assert_eq!(plan.unsupported_entries().len(), 1);
        assert_eq!(
            plan.entries()[0].decision,
            MixinDispatchDecision::SelectiveJvmTrap(VanillaMixinSite::ServerTickPost)
        );
        assert_eq!(
            plan.entries()[5].decision,
            MixinDispatchDecision::FastRustNative
        );
        assert!(matches!(
            plan.entries()[6].decision,
            MixinDispatchDecision::UnsupportedTarget(ref reason)
                if reason.contains("LevelRenderer#renderLevel")
        ));

        // Unhooked sites remain on the FastRustNative path.
        assert_eq!(
            plan.dispatch_for_site(VanillaMixinSite::BlockBreak),
            MixinDispatchDecision::FastRustNative
        );
        assert_eq!(
            plan.dispatch_for_site(VanillaMixinSite::LivingDamage),
            MixinDispatchDecision::SelectiveJvmTrap(VanillaMixinSite::LivingDamage)
        );

        let registry = MixinHookRegistry::new();
        plan.apply_to_mask(&registry);
        assert!(registry.is_hooked(VanillaMixinSite::ServerTickPost));
        assert!(registry.is_hooked(VanillaMixinSite::LivingDamage));
        assert!(registry.is_hooked(VanillaMixinSite::ExplosionDetonate));
        assert!(registry.is_hooked(VanillaMixinSite::FluidTick));
        assert!(registry.is_hooked(VanillaMixinSite::CommandExecute));
        assert!(!registry.is_hooked(VanillaMixinSite::BlockBreak));
        assert_eq!(registry.hooked_count(), 5);
    }
}
