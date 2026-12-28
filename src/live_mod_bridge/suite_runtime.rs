// SPDX-License-Identifier: LGPL-3.0-or-later

// === Consolidated from live_mod_bridge_suite_core.rs ===

/// Protocol 767 Play-phase clientbound Custom Payload packet id — the
/// verified `proto/src/data_v767.rs` entry `(Play, Clientbound,
/// "custom_payload", 0x19)`. Kept as a named constant so every emit site
/// reads the contract instead of a bare literal.
const LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID: i64 = 0x19;

/// Feature-independent mirror of
/// `mod_adapter_core::world_extensions::ProgressionVerdict`, so
/// `live_check_progression_barrier` keeps one signature (and one return
/// type) with or without `mod-suite`.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
enum LiveProgressionVerdict {
    /// No locked rule matched — the player may act freely.
    Allowed,
    /// A rule's advancement predicate is unmet; the area stays sealed.
    Locked {
        rule_id: String,
        missing_advancements: Vec<String>,
        block_break_blocked: bool,
        block_place_blocked: bool,
        effects: Vec<(String, u32, u8)>,
        periodic_damage: Option<(f32, u32)>,
    },
}

// Performance governors are opt-in and retain one bounded crowd density map
// for the server. Callers gate only idle AI with the crowd result; movement,
// gravity, combat and damage remain on the regular tick path. Chunk packet
// memoization deliberately lives in the two owners that already ship it —
// `play_protocol.rs::chunk_packet_cache` (uncompressed play frames) and
// `main.rs::state_chunk_packet_cache` (compressed section payloads) — so this
// bridge keeps no third copy of the same cache.
#[cfg(feature = "mod-suite")]
struct LiveServerPerfBridge {
    velocity: megu_core::server_perf_governors::VelocityViewGovernor,
    crowd: megu_core::server_perf_governors::CrowdTickGuard,
}

#[cfg(feature = "mod-suite")]
fn live_server_perf_bridge() -> &'static Mutex<LiveServerPerfBridge> {
    &mod_suite_stores_root().live_server_perf_bridge
}

/// Select the current tick's outgoing chunks, keeping forward Elytra reach.
#[cfg(feature = "mod-suite")]
#[allow(clippy::too_many_arguments)]
fn live_plan_velocity_chunks(
    view_distance: u8,
    player_chunk_x: i32,
    player_chunk_z: i32,
    velocity_x: f32,
    velocity_z: f32,
    load_scale: f32,
    max_chunks_per_tick: usize,
) -> Vec<(i32, i32)> {
    let mut bridge = live_server_perf_bridge()
        .lock_unpoison();
    bridge.velocity.set_view_distance(view_distance);
    bridge.velocity.plan_chunk_sends(
        player_chunk_x,
        player_chunk_z,
        velocity_x,
        velocity_z,
        load_scale,
        max_chunks_per_tick,
    )
}

/// Only idle AI may be deferred. Physics, damage and combat always run.
#[cfg(feature = "mod-suite")]
fn live_should_tick_crowd_mob_ai(
    entity_id: i64,
    chunk_x: i32,
    chunk_z: i32,
    tick: u64,
    chunk_entity_count: u32,
    is_critical: bool,
) -> bool {
    use megu_core::server_perf_governors::EntityTickClass;

    let mut bridge = live_server_perf_bridge()
        .lock_unpoison();
    bridge
        .crowd
        .set_chunk_entity_count(chunk_x, chunk_z, chunk_entity_count);
    let class = if is_critical {
        EntityTickClass::Critical
    } else {
        EntityTickClass::CrowdMob
    };
    let decision = bridge
        .crowd
        .decide(class, entity_id, chunk_x, chunk_z, tick);
    debug_assert!(decision.run_physics_and_damage());
    decision.run_idle_ai()
}

#[cfg(not(feature = "mod-suite"))]
fn live_should_tick_crowd_mob_ai(
    _entity_id: i64,
    _chunk_x: i32,
    _chunk_z: i32,
    _tick: u64,
    _chunk_entity_count: u32,
    _is_critical: bool,
) -> bool {
    true
}

// ===========================================================================
// mod-suite implementation
// ===========================================================================

#[cfg(feature = "mod-suite")]
use mod_adapter_core::auto_adapter::{
    auto_adapt_jar, auto_adapt_mods_dir, AdaptationTier, AutoAdaptOptions, JarAdaptationResult,
    ModsDirAdaptationReport, MAX_MODS_DIR_AGGREGATE_BYTES,
};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::bytecode_subset_vm::{
    execute_verified_method, parse_class_methods, verify_subset_method, HostCallKind, SubsetVmHost,
    VerifiedMethod, VmError, VmValue, DEFAULT_FUEL,
};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::capability_bus::{
    BlockCapabilityBus, BlockCoord, CapabilityFluidStack, CapabilityItemStack,
    CookingPotItemAdapter, FaceDirection, ItemTransferHandler, SimpleEnergyBuffer, SimpleFluidTank,
    SimpleSlotInventory,
};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::colossal_and_forge::{
    evaluate_breath_cone, BlockProbe, BreathEntity, BreathOutcome, ElementKind,
    ElementalBreathSpec, ForgeCellExpect, ForgePatternCell, ForgeTickEvents, GrowthStageCurve,
    MultiBlockForgeRuntime, MultiBlockForgeSpec, MultiPartHitbox, PartHit, PartKind,
    PartOffsetSpec,
};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::culinary_adapter::{
    is_heated, CookResult, CookingPotState, CulinaryDiscoveryStats, CulinaryRegistry,
    CuttingOutcome, IngredientMatcher, TagIndex,
};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::ecosystem_compat::{
    plan_dual_loader_mods_dir, AccessoryError, AccessoryInventory, AccessoryItem, AttributeTotals,
    DualLoaderPlan, MissingDependencyPlan, ModDependencyKind, ModDependencyOrdering,
    ModEnvironment,
};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::live_registry_bridge::{
    DynamicBlockStateEntry, RegistryContentIndex, UnifiedModRegistryPlan, MOD_REGISTRY_SYNC_CHANNEL,
};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::loot_modifier_engine::{
    detect_bytecode_loot_hooks, BytecodeLootHookReport, GlobalLootModifierEngine, LootDataEntry,
    LootDataLayer, LootDropItem, LootLayerKind, LootModifierContext, ModLootOverlayIndex,
};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::magic_primitives as lmb_magic;
#[cfg(feature = "mod-suite")]
use mod_adapter_core::mixin_lifter::{LiftedBinding, MixinLiftVerdict, StandardEventHook};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::mod_sync as lmb_sync;
#[cfg(feature = "mod-suite")]
use mod_adapter_core::provenance_diff::{
    DiffDomain, ProvenanceAction, ProvenanceDiffLedger, ReloadDiffSummary,
};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::recipe_conflict_unify::{
    InputSignature, MaterialUnifier, RecipeCandidate, RecipeConflictIndex,
};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::season_primitives::{
    encode_ssn1, seasonal_foliage_tint, seasonal_grass_tint, BiomeClimateClass, BiomeClimateRules,
    SeasonCalendarConfig, SeasonSignal, SeasonState, SeasonSyncState, SeasonalTintRules,
    SSN1_FRAME_LEN,
};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::unified_bundle::{DeclarativeModBundle, UnifiedModRuntime};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::unified_tags::{canonical_common_tag_id, TagDomain, UnifiedTagIndex};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::vanilla_qol_and_holidays::{
    chest_holiday_variant, evaluate_right_click_harvest, roll_halloween_headgear, CalendarDate,
    ChestVisualVariant, HalloweenHeadgearKind, HolidayConfig, QuarkCompatQolConfig,
};
#[cfg(feature = "mod-suite")]
use mod_adapter_core::version_compat::McVersion;
#[cfg(feature = "mod-suite")]
use mod_adapter_core::world_extensions::{
    AppleSkinDeltaTracker, ProgressionBarrierEngine, ProgressionRule, ProgressionVerdict,
    CHANNEL_APPLESKIN_EXHAUSTION, CHANNEL_APPLESKIN_SATURATION,
};
#[cfg(feature = "mod-suite")]
use mod_offload::auto_optimizer::{
    fingerprint_item_slots, pack_machine_key, AdaptivePollBackoff, AutoBulkSectionBatcher,
    AutoDeltaCoalescer, AutoRecipeMemoizer, BulkSectionBatch, DistanceTier, EmitDecision,
};
#[cfg(feature = "mod-suite")]
use mod_offload::lazy_catchup::{
    catch_up_furnace, catch_up_growth_stage, catch_up_machine_batch, CatchUpLimits,
    FurnaceCatchUpReport, FurnaceCatchUpState, HeadlessFactoryNode, HeadlessFactoryRegistry,
    MachineCatchUpReport, MachineCatchUpState, MILLI_PER_ITEM,
};

// Re-export the two loader-protocol modules from `megu-proto` so the live
// bridge hands its real runtime channel set to NeoForge/Fabric negotiation
// without duplicating or path-mounting the codec.
#[cfg(feature = "mod-suite")]
pub use megu_proto::{channel_router, neoforge_negotiation};

// The bridge speaks protocol 767 (Minecraft 1.21.1) exclusively — the release
// every adapter target pins. `megu_core`'s shared version table is the
// source of truth; if its protocol ever drifts from 767 this fails to compile
// instead of silently serving a wrong-version manifest or QoL payload.
#[cfg(feature = "mod-suite")]
const _: () = assert!(
    megu_core::version::TargetVersion::V1_21_1.protocol() == 767,
    "live mod bridge: protocol table drifted from 767"
);
#[cfg(feature = "mod-suite")]
const LIVE_MOD_MC_TARGET: McVersion = McVersion::V1_21_1;

/// Mod ids a native adapter installed beside this bridge owns, read from the
/// adapter's own declared block catalog rather than a privileged id list here.
///
/// The adapter owns which blocks it simulates; the bridge only needs the
/// namespaces that catalog covers so `auto_adapt` can tell a JAR with a native
/// surface from a purely generic one. An adapter that ships no block
/// declarations contributes nothing, so this can never name a mod the installed
/// adapters do not handle.
#[cfg(feature = "mod-suite")]
fn live_mod_flagship_ids() -> BTreeSet<String> {
    let mut namespaces = BTreeSet::new();
    for def in create_adapter::blockstates::core_create_block_defs() {
        if let Some((namespace, _)) = def.id.split_once(':') {
            namespaces.insert(namespace.to_string());
        }
    }
    namespaces
}

/// `MRS1` item-id base for generic `MEGU_MODS_DIR` mod entries, above every
/// other id space merged into one frame so no two registries can alias an
/// item id. Block states have no such second base: the JAR-first table below
/// owns them from `DEFAULT_BASE_STATE_ID` upward, so a `namespace:path`
/// resolves to the same state id in the plan and in the server registry.
#[cfg(feature = "mod-suite")]
const LIVE_MRS_GENERIC_ITEM_BASE: u32 = 2_000_000;

/// One serviced vanilla registry: its resource location and whether Megu owns a
/// runtime ID space for it. Only `BLOCK` and `ITEM` do — they are the two the
/// `S2` wire numbers, because Megu's internal block-state and item tables are
/// the only cross-side id spaces a mod can collide with.
#[cfg(all(feature = "mod-suite", feature = "neoforge-events"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LiveModRegistrationRegistry {
    key: &'static str,
    id_space: bool,
}

#[cfg(all(feature = "mod-suite", feature = "neoforge-events"))]
const fn live_mod_registration(key: &'static str, id_space: bool) -> LiveModRegistrationRegistry {
    LiveModRegistrationRegistry { key, id_space }
}

/// Canonical vanilla 1.21.1 registration order for every registry the NeoForge
/// adapter services, mirrored one-for-one by `net.megu.neoforge.RegistryRoster`.
///
/// Two positions are vanilla bootstrap dependencies, not preference: `BLOCK`
/// precedes `ITEM` (an item factory resolves its deferred block — `Items`
/// initialises after `Blocks`) and `MOB_EFFECT` precedes `POTION` (potion
/// entries reference `MobEffects`). The rest are independent of one another, so
/// they keep the roster order both sides publish. The adapter's `SR1` census
/// carries this order, and [`live_mod_registration_census_from_wire`] rejects
/// any census that disagrees with it, so the two lists cannot drift silently.
#[cfg(all(feature = "mod-suite", feature = "neoforge-events"))]
const LIVE_MOD_REGISTRATION_ROSTER: [LiveModRegistrationRegistry; 14] = [
    live_mod_registration("minecraft:block", true),
    live_mod_registration("minecraft:item", true),
    live_mod_registration("minecraft:block_entity_type", false),
    live_mod_registration("minecraft:entity_type", false),
    live_mod_registration("minecraft:fluid", false),
    live_mod_registration("minecraft:menu", false),
    live_mod_registration("minecraft:sound_event", false),
    live_mod_registration("minecraft:particle_type", false),
    live_mod_registration("minecraft:recipe_type", false),
    live_mod_registration("minecraft:recipe_serializer", false),
    live_mod_registration("minecraft:creative_mode_tab", false),
    live_mod_registration("minecraft:data_component_type", false),
    live_mod_registration("minecraft:mob_effect", false),
    live_mod_registration("minecraft:potion", false),
];

/// One decoded `SR1` census: the serviced registries in the adapter's posting
/// order plus the names each one registered, keyed by registry.
#[cfg(all(feature = "mod-suite", feature = "neoforge-events"))]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct LiveModRegistrationCensus {
    order: Vec<&'static str>,
    entries: BTreeMap<&'static str, Vec<String>>,
}

#[cfg(all(feature = "mod-suite", feature = "neoforge-events"))]
impl LiveModRegistrationCensus {
    /// Registered names for one serviced registry; empty when it registered
    /// nothing (or is not part of this roster at all).
    fn entries_for(&self, registry: &str) -> &[String] {
        self.entries
            .get(registry)
            .map_or(&[], std::vec::Vec::as_slice)
    }

    /// Serviced registries the adapter closed, in posting order.
    fn registry_count(&self) -> usize {
        self.order.len()
    }

    /// Every registered name across all serviced registries.
    fn entry_count(&self) -> usize {
        self.entries.values().map(Vec::len).sum()
    }
}

/// Whether `name` is a legal dynamic registry name: `namespace:path`, a
/// non-`minecraft` namespace (a mod may not claim vanilla's namespace), and the
/// same character set the S2 wire enforces.
#[cfg(all(feature = "mod-suite", feature = "neoforge-events"))]
fn live_mod_registration_name_valid(name: &str) -> bool {
    let common_char =
        |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.-".contains(&byte);
    let Some((namespace, path)) = name.split_once(':') else {
        return false;
    };
    !namespace.is_empty()
        && namespace != "minecraft"
        && namespace.bytes().all(common_char)
        && !path.is_empty()
        && path.bytes().all(|byte| common_char(byte) || byte == b'/')
}

/// Decode the adapter's frozen `SR1` census and prove it is the roster this
/// bridge services, in the canonical order, with legal names.
///
/// Fails closed and whole: an unknown registry, a missing one, a reorder, a
/// duplicate name, or a name that is out of sorted order rejects the whole
/// census, so a partial registration set can never be published as if it were
/// the adapter's.
#[cfg(all(feature = "mod-suite", feature = "neoforge-events"))]
fn live_mod_registration_census_from_wire(wire: &str) -> Result<LiveModRegistrationCensus, String> {
    let mut lines = wire.split('\n');
    if lines.next() != Some("SR1") {
        return Err("invalid SR1 registration census header".into());
    }
    let mut census = LiveModRegistrationCensus::default();
    let mut current: Option<&'static str> = None;
    let mut terminated = false;
    for line in lines {
        if terminated {
            return Err("trailing records after SR1 census terminator".into());
        }
        if line == "end" {
            terminated = true;
            continue;
        }
        let mut fields = line.split('\t');
        match fields.next() {
            Some("R") => {
                let (Some(key), None) = (fields.next(), fields.next()) else {
                    return Err(format!("malformed SR1 registry record {line:?}"));
                };
                let slot = LIVE_MOD_REGISTRATION_ROSTER
                    .get(census.order.len())
                    .ok_or_else(|| {
                        format!("SR1 census has more registries than the roster: {key:?}")
                    })?;
                if slot.key != key {
                    return Err(format!(
                        "SR1 registry {key:?} is out of canonical order, expected {:?}",
                        slot.key
                    ));
                }
                census.order.push(slot.key);
                census.entries.insert(slot.key, Vec::new());
                current = Some(slot.key);
            }
            Some("E") => {
                let (Some(registry), Some(name), None) = (fields.next(), fields.next(), fields.next())
                else {
                    return Err(format!("malformed SR1 entry record {line:?}"));
                };
                let Some(registry) = current.filter(|open| *open == registry) else {
                    return Err(format!(
                        "SR1 entry {name:?} for a registry that is not open: {registry:?}"
                    ));
                };
                if !live_mod_registration_name_valid(name) {
                    return Err(format!("invalid dynamic registry name: {name}"));
                }
                let names = census
                    .entries
                    .get_mut(registry)
                    .ok_or("SR1 entry without a registry slot")?;
                if names.last().is_some_and(|last| last.as_str() >= name) {
                    return Err(format!(
                        "duplicate or out-of-order SR1 registry entry {name:?}"
                    ));
                }
                names.push(name.to_string());
            }
            _ => return Err(format!("unknown SR1 record {line:?}")),
        }
    }
    if !terminated {
        return Err("missing SR1 registration census terminator".into());
    }
    if census.order.len() != LIVE_MOD_REGISTRATION_ROSTER.len() {
        return Err(format!(
            "SR1 census closed {} of {} serviced registries",
            census.order.len(),
            LIVE_MOD_REGISTRATION_ROSTER.len()
        ));
    }
    Ok(census)
}

/// Install the census the mounted NeoForge adapter published at bootstrap.
///
/// Returns `None` when no adapter is mounted, so a Rust-only server reports no
/// registry roster at all instead of an invented one.
#[cfg(all(feature = "mod-suite", feature = "neoforge-events"))]
fn live_mod_install_registration_census() -> Option<LiveModRegistrationCensus> {
    let runtime = java_compat::NEOFORGE.get()?;
    match live_mod_registration_census_from_wire(runtime.registration_census()) {
        Ok(census) => {
            eprintln!(
                "[live-mods] NeoForge registry roster: {} serviced registr{} in canonical order, {} named entr{}",
                census.registry_count(),
                if census.registry_count() == 1 { "y" } else { "ies" },
                census.entry_count(),
                if census.entry_count() == 1 { "y" } else { "ies" },
            );
            for registry in LIVE_MOD_REGISTRATION_ROSTER.iter().filter(|entry| entry.id_space) {
                eprintln!(
                    "[live-mods] NeoForge {}: {} S2-numbered registration(s)",
                    registry.key,
                    census.entries_for(registry.key).len(),
                );
            }
            Some(census)
        }
        Err(error) => {
            // A divergent roster is a bridge defect, not a mod's fault: report
            // it and keep serving with no census rather than a partial one.
            eprintln!("[live-mods] NeoForge registration census rejected: {error}");
            None
        }
    }
}

/// Read the adapter's frozen registry census exactly once, on the first tick
/// that has a live adapter mounted. The Java owner thread starts after
/// `live_mod_suite_boot`, so the suite boot cannot read it; the tick dispatch
/// is the first place an adapter is provably present, and one relaxed atomic
/// load keeps every later tick free.
#[cfg(all(feature = "mod-suite", feature = "neoforge-events"))]
fn live_mod_install_registration_census_once() {
    static PENDING: AtomicBool = AtomicBool::new(true);
    if !PENDING.swap(false, Ordering::AcqRel) {
        return;
    }
    let _ = live_mod_install_registration_census();
}

#[cfg(all(test, feature = "mod-suite"))]
mod live_server_perf_bridge_tests {
    use super::*;

    #[test]
    fn live_perf_bridge_elytra_cone_retains_forward_distance() {
        let planned = live_plan_velocity_chunks(12, 0, 0, 1.4, 0.0, 0.35, 1024);
        assert!(planned.contains(&(12, 0)));
        assert!(!planned.contains(&(-12, 0)));
        assert!(planned.len() <= 1024);
    }

    #[test]
    fn live_perf_bridge_crowd_ai_strides_without_skipping_physics() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        use megu_core::server_perf_governors::{EntityTickClass, TickDecision};

        let entity_id = 203;
        let (cx, cz) = (900, 901);
        let ticks: Vec<bool> = (0..15)
            .map(|tick| live_should_tick_crowd_mob_ai(entity_id, cx, cz, tick, 40, false))
            .collect();
        assert_eq!(ticks.iter().filter(|&&t| t).count(), 5);
        assert!(live_should_tick_crowd_mob_ai(
            entity_id, cx, cz, 0, 40, true
        ));
        assert_eq!(
            live_server_perf_bridge()
                .lock_unpoison()
                .crowd
                .decide(EntityTickClass::CrowdMob, entity_id, cx, cz, 0),
            TickDecision::PhysicsOnly
        );
        assert!(TickDecision::PhysicsOnly.run_physics_and_damage());
    }
}

/// Audit record for one scanned mod JAR: the `auto_adapter` verdict and the
/// plain-language diagnostic the startup report prints.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug)]
struct LiveModJarReport {
    file_name: String,
    mod_id: String,
    tier: AdaptationTier,
    diagnostic: String,
    classes_scanned: usize,
    mixin_sites: usize,
    skipped_client_mixins: usize,
}

#[cfg(feature = "mod-suite")]
type LiveAdaptedJar = (String, Result<JarAdaptationResult, String>);

#[cfg(feature = "mod-suite")]
type LiveLootSourceTexts = BTreeMap<(String, String), String>;

#[cfg(feature = "mod-suite")]
impl LiveModJarReport {
    fn from_result(file_name: &str, result: &JarAdaptationResult, diagnostic: String) -> Self {
        let scan = result.mixin_scan.as_ref();
        Self {
            file_name: file_name.to_string(),
            mod_id: result
                .mod_id()
                .map_or_else(|| live_mod_file_stem(file_name), str::to_string),
            tier: result.tier,
            diagnostic,
            classes_scanned: scan.map_or(0, |s| s.classes_scanned),
            mixin_sites: scan.map_or(0, |s| s.sites.len()),
            skipped_client_mixins: scan.map_or(0, |s| s.skipped_client_mixins),
        }
    }
}

/// What was automatically onboarded from a JAR. Lifted bindings are installed
/// only for a fully verified [`AdaptationTier::Tier2LiftedShim`]
/// classification; Tier 3 is diagnostic and auto-skipped JARs record no
/// summary at all.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug)]
struct AutoAdaptedModSummary {
    file_name: String,
    mod_id: String,
    tier: AdaptationTier,
    lifted_hooks: Vec<LiftedBinding>,
    cooking_recipes: usize,
    cutting_recipes: usize,
    tag_files: usize,
    tag_values: usize,
}

/// Everything the live mod suite owns at runtime. `active` stays false until
/// `live_mod_suite_boot` (or a test) arms a surface — an unarmed suite is a
/// zero-cost no-op for every emitter below.
#[cfg(feature = "mod-suite")]
struct LiveModSuite {
    /// `true` once boot ran: QoL emitters and the dig gate consult it before
    /// doing any work.
    active: bool,
    /// Per-JAR classification audit, in sorted file order.
    reports: Vec<LiveModJarReport>,
    /// Validated native bundle registry, shared with the live boot surfaces.
    unified: UnifiedModRuntime,
    /// Automatic JAR adaptation receipts, including Tier 3 diagnostics.
    auto_adapted: Vec<AutoAdaptedModSummary>,
    /// Verified Tier 2 event bindings, keyed by the source mod id.
    lifted_hooks: Vec<(String, LiftedBinding)>,
    /// Per-standard-hook dispatch counters — proof a registered binding
    /// actually fired on a live path (diagnostics + tests).
    hook_fires: BTreeMap<StandardEventHook, u64>,
    /// Validated merged Fabric + NeoForge server-side manifest table.
    dual_loader: DualLoaderPlan,
    /// Methods verified against the restricted JVM opcode and host-call sets.
    damage_hooks: Vec<VerifiedMethod>,
    /// Merged Farmer's Delight + addon culinary content across all loaded
    /// JARs (cooking/cutting recipes, tags, loot modifiers, food specs).
    culinary: CulinaryRegistry,
    /// Aggregated discovery counters over `culinary` (for the boot report).
    culinary_stats: CulinaryDiscoveryStats,
    /// Live pots are keyed by dimension and block position. Each pot lives
    /// inside the same `CookingPotItemAdapter` the shared capability bus
    /// points at (see `LiveSharedItemEndpoint`), so items a Create duct or
    /// a foreign mod pushes through the bus land in the canonical state
    /// the deadline scheduler advances — never a shadow copy.
    cooking_pots: HashMap<(DimId, i32, i32, i32), Arc<Mutex<CookingPotItemAdapter>>>,
    /// One merged `#c:`/`#forge:`/`#neoforge:` tag index over every
    /// scanned mod JAR (Jar-in-Jar members folded in), seeded with the
    /// Vanilla 1.21.1 `c:` baseline. `live_unified_tag_matches` answers
    /// cross-mod membership probes off it, and `scan_mods_dir` folds its
    /// flattened contents back into `culinary.tags` so nested-tag recipes
    /// match uniformly on either spelling.
    unified_tags: UnifiedTagIndex,
    /// Only active completion deadlines enter the scheduler. Idle pots have
    /// no entries and therefore cost no work during ticks.
    cooking_deadlines: std::collections::BTreeSet<(u64, DimId, i32, i32, i32)>,
    /// Coalesced cooking-pot cluster for delta-sync flushing.
    pot_cluster: mod_adapter_core::culinary_adapter::CookingPotCluster,
    /// Active modded creature lifecycle instances stepped on `live_mod_tick`.
    creatures: Vec<(
        mod_adapter_core::creature_primitives::CreatureSpec,
        mod_adapter_core::creature_primitives::CreatureState,
    )>,
    /// Independent Curios/Trinkets-compatible inventories for each player.
    accessories: HashMap<String, AccessoryInventory>,
    /// Declarative dimension/biome progression gates; empty = no gating.
    barriers: ProgressionBarrierEngine,
    /// `(player, advancement)` grants for ids the vanilla advancement tree
    /// cannot represent — modded progression credited by a Tier 2 shim event
    /// hook or an operator. Merged into every per-player barrier check.
    extra_advancements: BTreeSet<(String, String)>,
    /// Per-eid AppleSkin delta suppressors (keyed like every other per-player
    /// runtime map).
    appleskin: HashMap<i32, AppleSkinDeltaTracker>,
    /// Last successfully sent SSN1 frame, scoped to the player's session.
    season_sync: HashMap<i32, ([u8; 16], [u8; SSN1_FRAME_LEN])>,
    /// Encoded `MSY1` body for `megu:mod_sync_v1`, validated at arm time.
    mod_sync_body: Option<Vec<u8>>,
    mod_sync_root_hash: Option<[u8; 32]>,
    /// Deterministic `MRS1` registry plan over every successfully adapted
    /// JAR's declared blockstates/items, built once by `scan_mods_dir`.
    /// `None` when no `mods/` scan ran or the plan rejected the content.
    registry_plan: Option<UnifiedModRegistryPlan>,
    /// Content generation for the MRS1-synced registry inputs, bumped by
    /// `scan_mods_dir` — the only production writer of `registry_plan`.
    /// Folded into the join-frame cache key so a join after a rescan never
    /// replays a stale registry.
    registry_revision: u64,
    /// One cached `MRS1` frame keyed by the registry inputs it was built
    /// from. `None` until the first join builds it, and after any
    /// invalidation — subsequent joins hand the same `Arc` back in O(1).
    mrs1_cache: Option<Mrs1FrameCache>,
    /// OreDictionary-style recipe de-confliction surface, rebuilt at the end
    /// of every `scan_mods_dir`: overlapping culinary recipes register under
    /// their input signature so `resolve` ranks them deterministically
    /// (vanilla first, then recipe id).
    recipe_conflicts: RecipeConflictIndex,
    /// Canonicalises equivalent material ids through the merged unified tag
    /// index. Disabled by default for strict Vanilla parity; consulted by
    /// the live recipe lookup surface.
    material_unifier: MaterialUnifier,
    /// Solver-admitted `mods/` file names. Only these JARs may publish any
    /// registry, tag, recipe, loot or hook content.
    admitted_jars: BTreeSet<String>,
    /// Solver-admitted primary mod ids, in the same admission decision.
    admitted_mod_ids: BTreeSet<String>,
    /// Dependency-first mod load order over the admitted mod set: `BEFORE` and
    /// `AFTER` edges plus every solver-required edge, ties broken by mod id.
    /// Adoption and the boot report follow this order, so a JAR that declares
    /// `before = ["other"]` loads first regardless of its file name.
    load_order: Vec<String>,
    /// Structured dependency-resolution diagnostics surfaced to operators.
    dependency_resolution: MissingDependencyPlan,
    /// Winning mod loot-table JSON by canonical table id (world datapacks
    /// remain a higher overlay layer at publish time).
    loot_tables_raw: BTreeMap<String, String>,
    loot_overlay: ModLootOverlayIndex,
    glm_engine: GlobalLootModifierEngine,
    loot_provenance: ProvenanceDiffLedger,
    previous_loot_provenance: ProvenanceDiffLedger,
    loot_reload_diff: ReloadDiffSummary,
    loot_diagnostics: Vec<String>,
    bytecode_loot_hooks: Vec<BytecodeLootHookReport>,
    addon_unsupported_serializers: BTreeSet<String>,
}

/// The inputs one `MRS1` frame is a pure function of: the suite's registry
/// revision, whether Create is armed, and the shape of every contributing
/// table. Cheap to recompute — comparing this key is the whole cache-hit
/// cost.
#[cfg(feature = "mod-suite")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mrs1FrameKey {
    registry_revision: u64,
    create_enabled: bool,
    create_state_count: usize,
    plan_state_count: usize,
    plan_item_count: usize,
}

#[cfg(feature = "mod-suite")]
#[derive(Clone, Debug)]
struct Mrs1FrameCache {
    key: Mrs1FrameKey,
    frame: Option<Arc<[u8]>>,
}

#[cfg(feature = "mod-suite")]
fn live_mod_result_verified(result: &JarAdaptationResult) -> bool {
    matches!(
        result.tier,
        AdaptationTier::NativeBundle | AdaptationTier::Tier2LiftedShim
    )
}

#[cfg(feature = "mod-suite")]
fn strict_dependency_admission(
    plan: &DualLoaderPlan,
) -> (BTreeSet<String>, BTreeSet<String>, Vec<String>) {
    let mut blocked = BTreeSet::new();
    for missing in &plan.missing_dependencies {
        blocked.insert(missing.mod_id.clone());
    }
    for mismatch in &plan.version_mismatches {
        blocked.insert(mismatch.mod_id.clone());
    }
    for conflict in &plan.dependency_conflicts {
        if conflict.kind == ModDependencyKind::Incompatible {
            blocked.insert(conflict.mod_id.clone());
        }
    }
    for cycle in &plan.dependency_cycles {
        blocked.extend(cycle.members.iter().cloned());
    }
    loop {
        let before = blocked.len();
        for planned in &plan.unified_mods {
            if blocked.contains(&planned.mod_id) {
                continue;
            }
            let depends_on_blocked = planned.dependencies.iter().any(|dep| {
                dep.solver_required()
                    && dep.side != ModEnvironment::Client
                    && blocked.contains(&dep.mod_id)
            });
            if depends_on_blocked {
                blocked.insert(planned.mod_id.clone());
            }
        }
        if blocked.len() == before {
            break;
        }
    }
    let mut jars = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut diagnostics = Vec::new();
    for planned in &plan.unified_mods {
        if blocked.contains(&planned.mod_id) {
            diagnostics.push(format!(
                "{} ({}) blocked: required dependency closure is incomplete or unsafe",
                planned.mod_id, planned.jar_name
            ));
        } else {
            jars.insert(planned.jar_name.clone());
            ids.insert(planned.mod_id.clone());
        }
    }
    (jars, ids, diagnostics)
}

/// Dependency-first mod load order over `plan`'s `BEFORE` / `AFTER` /
/// solver-`REQUIRED` edges.
///
/// Ties break on the mod id, never the JAR file name: two JARs claiming one mod
/// id, or the same mod set renamed on disk, must produce the identical order,
/// and a file can never move itself ahead of a declared dependency. Names are
/// resolved through `declared_mod_ids`, so a mod that declares its id under
/// nested metadata still orders correctly.
///
/// `BEFORE` constrains ordering even for an optional edge; an unordered edge
/// contributes only when the solver requires it; an `AFTER` edge is the reverse
/// edge. Config-conditional, incompatible and client-side edges never order a
/// dedicated server, exactly as in the admission graph.
#[cfg(feature = "mod-suite")]
fn live_mod_mod_load_order(plan: &DualLoaderPlan) -> Vec<String> {
    let mut provider: BTreeMap<&str, &str> = BTreeMap::new();
    for planned in &plan.unified_mods {
        for declared in &planned.declared_mod_ids {
            provider.entry(declared.as_str()).or_insert(planned.mod_id.as_str());
        }
    }
    let mut graph: BTreeMap<String, BTreeSet<String>> = plan
        .unified_mods
        .iter()
        .map(|planned| (planned.mod_id.clone(), BTreeSet::new()))
        .collect();
    for planned in &plan.unified_mods {
        for dependency in &planned.dependencies {
            if dependency.condition.is_some()
                || dependency.kind == ModDependencyKind::Incompatible
                || dependency.side == ModEnvironment::Client
            {
                continue;
            }
            let Some(dependency_owner) = provider.get(dependency.mod_id.as_str()) else {
                continue;
            };
            let required = dependency.solver_required();
            match dependency.ordering {
                // The dependency loads first, whatever its own name.
                ModDependencyOrdering::Before => {
                    if let Some(edges) = graph.get_mut(*dependency_owner) {
                        edges.insert(planned.mod_id.clone());
                    }
                }
                ModDependencyOrdering::None if required => {
                    if let Some(edges) = graph.get_mut(*dependency_owner) {
                        edges.insert(planned.mod_id.clone());
                    }
                }
                // `after = [...]`: this mod loads before the named one.
                ModDependencyOrdering::After => {
                    if let Some(edges) = graph.get_mut(&planned.mod_id) {
                        edges.insert((*dependency_owner).to_string());
                    }
                }
                _ => {}
            }
        }
    }
    let mut indegree: BTreeMap<String, usize> = graph.keys().map(|id| (id.clone(), 0)).collect();
    for edges in graph.values() {
        for target in edges {
            if let Some(degree) = indegree.get_mut(target) {
                *degree += 1;
            }
        }
    }
    let mut ready: BTreeSet<String> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut order = Vec::with_capacity(indegree.len());
    while let Some(node) = ready.iter().next().cloned() {
        ready.remove(&node);
        for target in graph.get(&node).into_iter().flatten() {
            if let Some(degree) = indegree.get_mut(target) {
                *degree -= 1;
                if *degree == 0 {
                    ready.insert(target.clone());
                }
            }
        }
        order.push(node);
    }
    // Real cycles keep the orderable prefix and stay visible: the members are
    // sorted by mod id so the tail is as deterministic as the head, and
    // `DualLoaderPlan::dependency_cycles` already reports them separately.
    let mut cyclic: Vec<String> = indegree
        .into_iter()
        .filter(|(id, degree)| *degree > 0 && !order.contains(id))
        .map(|(id, _)| id)
        .collect();
    cyclic.sort();
    order.extend(cyclic);
    order
}

/// Adoption rank for one adapted JAR: its position in the dependency order,
/// then its own mod id, so two rows that resolve to the same position still
/// sort by id rather than by file name.
#[cfg(feature = "mod-suite")]
fn live_mod_adoption_rank(
    result: Option<&JarAdaptationResult>,
    file_name: &str,
    positions: &BTreeMap<String, usize>,
) -> (usize, String) {
    let mod_id = result
        .and_then(JarAdaptationResult::mod_id)
        .map_or_else(|| live_mod_file_stem(file_name), str::to_string);
    let position = positions.get(&mod_id).copied().unwrap_or(positions.len());
    (position, mod_id)
}

// === Consolidated from live_mod_bridge_loot.rs ===

#[cfg(feature = "mod-suite")]
fn live_loot_table_id_from_path(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() < 4 || parts[0] != "data" {
        return None;
    }
    if parts[2] != "loot_table" && parts[2] != "loot_tables" {
        return None;
    }
    let stem = parts[3..].join("/");
    let stem = stem.strip_suffix(".json")?;
    Some(format!("{}:{stem}", parts[1]))
}

#[cfg(feature = "mod-suite")]
fn live_namespaced_item_name(name: &str) -> String {
    if name.contains(':') {
        name.to_string()
    } else {
        format!("minecraft:{name}")
    }
}

#[cfg(feature = "mod-suite")]
fn live_mod_with_registry_plan<R>(
    resolve: impl FnOnce(&UnifiedModRegistryPlan) -> Option<R>,
) -> Option<R> {
    let suite = live_mod_suite().lock_unpoison();
    resolve(suite.registry_plan.as_ref()?)
}

#[cfg(feature = "mod-suite")]
fn live_mod_registry_item_id(name: &str) -> Option<i64> {
    let canonical = live_namespaced_item_name(name);
    live_mod_with_registry_plan(|plan| {
        plan.items
            .iter()
            .find(|(_, item)| **item == canonical)
            .map(|(id, _)| i64::from(*id))
    })
}

#[cfg(feature = "mod-suite")]
fn live_mod_registry_item_name(item: i64) -> Option<String> {
    let id = u32::try_from(item).ok()?;
    live_mod_with_registry_plan(|plan| plan.resolve_item(id).map(str::to_string))
}

#[cfg(feature = "mod-suite")]
fn inject_live_mod_loot_underlay(content: &mut DatapackContent, tables: &BTreeMap<String, String>) {
    for (key, body) in tables {
        if content.loot_raw.contains_key(key) {
            continue;
        }
        let rel = key.split_once(':').map(|(_, rel)| rel).unwrap_or(key);
        content.read_loot(key.clone(), rel, body);
    }
}

#[cfg(feature = "mod-suite")]
fn apply_live_mod_loot_underlay_to_content(content: &mut DatapackContent) {
    let tables = live_mod_suite()
        .lock_unpoison()
        .loot_tables_raw
        .clone();
    inject_live_mod_loot_underlay(content, &tables);
}

#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn apply_live_mod_loot_underlay_to_content(_content: &mut DatapackContent) {}

#[cfg(feature = "mod-suite")]
fn publish_live_mod_loot_underlay(tables: &BTreeMap<String, String>) {
    if tables.is_empty() {
        return;
    }
    let mut content = DatapackContent::default();
    inject_live_mod_loot_underlay(&mut content, tables);
    let mut loot = loot_tables().lock_unpoison();
    let mut raw = raw_loot_tables().lock_unpoison();
    let mut mob = mob_loot_tables().lock_unpoison();
    for (key, body) in content.loot_raw {
        raw.entry(key).or_insert(body);
    }
    for (key, pools) in content.loot {
        loot.entry(key).or_insert(pools);
    }
    for (etype, pools) in content.mob_loot {
        mob.entry(etype).or_insert(pools);
    }
}

#[cfg(feature = "mod-suite")]
fn live_drop_item_name(item: i64) -> Option<String> {
    item_to_name(item)
        .map(str::to_string)
        .or_else(|| live_mod_registry_item_name(item))
}

#[cfg(feature = "mod-suite")]
fn live_stacks_to_loot_drops(drops: &[Stack]) -> Vec<(LootDropItem, Comps)> {
    drops
        .iter()
        .filter_map(|(item, count, comps)| {
            live_drop_item_name(*item)
                .map(|name| (LootDropItem::new(name, u32::from(*count)), comps.clone()))
        })
        .collect()
}

#[cfg(feature = "mod-suite")]
fn live_loot_drops_to_stacks(
    drops: Vec<LootDropItem>,
    original: &[(LootDropItem, Comps)],
) -> Vec<Stack> {
    drops
        .into_iter()
        .enumerate()
        .filter_map(|(index, drop)| {
            let item =
                name_to_item(&drop.item).or_else(|| live_mod_registry_item_id(&drop.item))?;
            let count = drop.count.clamp(1, u32::from(u8::MAX)) as u8;
            let comps = original
                .get(index)
                .filter(|(old, _)| old.item == drop.item)
                .map(|(_, comps)| comps.clone())
                .unwrap_or_default();
            Some((item, count, comps))
        })
        .collect()
}

#[cfg(feature = "mod-suite")]
fn live_loot_seed_with_context(
    mut seed: u64,
    dim: DimId,
    pos: Option<(i32, i32, i32)>,
    table: &str,
) -> u64 {
    for byte in table.as_bytes() {
        seed = (seed ^ u64::from(*byte)).wrapping_mul(0x1000_0000_01b3);
    }
    seed ^= u64::from(dim.raw()) << 48;
    if let Some((x, y, z)) = pos {
        seed ^= (x as i64 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ (y as i64 as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9)
            ^ (z as i64 as u64).wrapping_mul(0x94d0_49bb_1331_11eb);
    }
    seed
}

#[cfg(feature = "mod-suite")]
fn apply_live_mod_loot_modifiers(
    loot_table_id: &str,
    dim: DimId,
    pos: Option<(i32, i32, i32)>,
    killer_is_player: bool,
    held_tool_name: Option<&str>,
    drops: Vec<Stack>,
    seed: u64,
) -> Vec<Stack> {
    let (mut engine, tables, item_tags) = {
        let suite = live_mod_suite().lock_unpoison();
        if !suite.active || suite.glm_engine.active_order().is_empty() {
            return drops;
        }
        (
            suite.glm_engine.clone(),
            suite.loot_tables_raw.clone(),
            suite.unified_tags.export_flat(TagDomain::Item),
        )
    };
    let seed = live_loot_seed_with_context(seed, dim, pos, loot_table_id);
    let original = live_stacks_to_loot_drops(&drops);
    let mut glm_drops: Vec<LootDropItem> = original.iter().map(|(drop, _)| drop.clone()).collect();
    let context = LootModifierContext {
        held_tool: held_tool_name.map(str::to_string),
        item_tags,
        killed_by_player: killer_is_player,
        enchanted_bonus_level: 0,
    };
    let resolver = |table: &str| {
        tables.get(table).map_or_else(Vec::new, |json| {
            live_stacks_to_loot_drops(&roll_loot_table_stacks(json, seed as i64, None))
                .into_iter()
                .map(|(drop, _)| drop)
                .collect()
        })
    };
    let report =
        engine.apply_loot_modifiers(loot_table_id, &context, &mut glm_drops, resolver, seed);
    if !report.fired_modifiers.is_empty() || !report.diagnostics.is_empty() {
        let mut suite = live_mod_suite().lock_unpoison();
        for modifier in &report.fired_modifiers {
            suite.loot_provenance.record_action(
                DiffDomain::LootTable,
                loot_table_id.to_string(),
                modifier.clone(),
                ProvenanceAction::ModifiedByGlm,
                format!("{modifier} modified {loot_table_id}"),
                None,
            );
        }
        suite.loot_diagnostics.extend(report.diagnostics.clone());
    }
    live_loot_drops_to_stacks(glm_drops, &original)
}

#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn apply_live_mod_loot_modifiers(
    _loot_table_id: &str,
    _dim: DimId,
    _pos: Option<(i32, i32, i32)>,
    _killer_is_player: bool,
    _held_tool_name: Option<&str>,
    drops: Vec<Stack>,
    _seed: u64,
) -> Vec<Stack> {
    drops
}

#[cfg(feature = "mod-suite")]
fn live_json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(feature = "mod-suite")]
fn live_missing_dependency_plan_json(report: &MissingDependencyPlan) -> String {
    fn strings(values: &[String]) -> String {
        format!(
            "[{}]",
            values
                .iter()
                .map(|v| live_json_escape(v))
                .collect::<Vec<_>>()
                .join(",")
        )
    }
    let missing = report
        .missing_required
        .iter()
        .map(|m| {
            format!(
                "{{\"mod_id\":{},\"required_mod_id\":{},\"version_range\":{}}}",
                live_json_escape(&m.mod_id),
                live_json_escape(&m.required_mod_id),
                m.version_range
                    .as_deref()
                    .map(live_json_escape)
                    .unwrap_or_else(|| "null".into())
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"admitted\":{},\"missing_required\":[{}],\"client_only_skipped\":{},\"modrinth_candidates\":{}}}",
        strings(&report.admitted),
        missing,
        strings(&report.client_only_skipped),
        report.modrinth_candidates.len()
    )
}

#[cfg(feature = "mod-suite")]
fn live_provenance_diff_json() -> String {
    let suite = live_mod_suite().lock_unpoison();
    let diff = suite.loot_reload_diff;
    let hooks = suite
        .bytecode_loot_hooks
        .iter()
        .map(|report| {
            format!(
                "{{\"mod_id\":{},\"hooks_detected\":{},\"requires_jvm_offload_for_loot\":{}}}",
                live_json_escape(&report.mod_id),
                report.hooks_detected.len(),
                report.requires_jvm_offload_for_loot
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let diagnostics = suite
        .loot_diagnostics
        .iter()
        .map(|line| live_json_escape(line))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"schema\":\"megu-live-provenance-diff/1\",\"dependency_resolution\":{},\"reload_diff_summary\":{{\"added_recipes\":{},\"overridden_loot_tables\":{},\"active_glm_rules\":{},\"added_tags\":{},\"added_translations\":{},\"conflict_count\":{}}},\"active_glm_modifiers\":{},\"bytecode_loot_hooks\":[{}],\"loot_diagnostics\":[{}],\"provenance\":{}}}",
        live_missing_dependency_plan_json(&suite.dependency_resolution),
        diff.added_recipes,
        diff.overridden_loot_tables,
        diff.active_glm_rules,
        diff.added_tags,
        diff.added_translations,
        diff.conflict_count,
        suite.glm_engine.active_order().len(),
        hooks,
        diagnostics,
        suite.loot_provenance.to_json()
    )
}

#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_provenance_diff_json() -> String {
    "{\"schema\":\"megu-live-provenance-diff/1\",\"records\":[],\"conflicts\":[]}".to_string()
}

// === Consolidated from live_mod_bridge_runtime.rs ===

/// A bounded ZIP central-directory reader for `.class` member bytes. The
/// adapter's public manifest scanner validates the mod archive separately.
/// This reader accepts STORE and DEFLATE, checks size and CRC, and never
/// executes or loads a JVM class.
#[cfg(feature = "mod-suite")]
fn live_mod_class_members(jar: &[u8]) -> Result<Vec<(String, Vec<u8>)>, &'static str> {
    const MAX_CLASSES: usize = 8192;
    const MAX_CLASS_BYTES: usize = 2 * 1024 * 1024;
    const MAX_TOTAL_CLASS_BYTES: usize = 64 * 1024 * 1024;

    let index = megu_core::zip_archive::ZipSliceIndex::open_filtered(jar, |name| {
        name.ends_with(".class")
    })
    .map_err(|_| "invalid zip archive")?;
    let mut decoded_total = 0usize;
    let mut classes = Vec::new();
    for meta in index.entries() {
        if meta.archive_id != 0 {
            continue;
        }
        if classes.len() >= MAX_CLASSES || meta.uncompressed_size > MAX_CLASS_BYTES as u64 {
            return Err("class count or size bound exceeded");
        }
        let decoded = index
            .read_entry(&meta.name, MAX_CLASS_BYTES)
            .map_err(|_| "invalid class zip member")?;
        decoded_total = decoded_total
            .checked_add(decoded.len())
            .ok_or("class total size overflow")?;
        if decoded.len() as u64 != meta.uncompressed_size || decoded_total > MAX_TOTAL_CLASS_BYTES {
            return Err("class expanded size mismatch or total bound exceeded");
        }
        if megu_core::hash::crc32_ieee(&decoded) != meta.crc32 {
            return Err("class crc mismatch");
        }
        classes.push((meta.name.clone(), decoded));
    }
    Ok(classes)
}

/// The process-wide suite. Constructed empty: until `live_mod_suite_boot`
/// runs (or a test installs a suite) every surface is inert.
#[cfg(feature = "mod-suite")]
fn live_mod_suite() -> &'static Mutex<LiveModSuite> {
    &mod_suite_stores_root().live_mod_suite
}

#[cfg(feature = "mod-suite")]
use crate::block_registry::{
    live_mod_block_registry, live_mod_block_registry_provenance,
    live_mod_log_catalog_name_fallback, live_mod_publish_block_registry,
};

/// Lock-free "a mod event hook might fire" gate consulted by every live
/// dispatch site: vanilla and zero-mod servers pay exactly one relaxed
/// atomic load. Refreshed whenever the process-wide suite is (re)installed
/// — `live_mod_suite_boot` in production, `fresh_suite`/suite installs in
/// tests — so a stale `true` can only cost one suite-lock re-check, never a
/// missed hook.
#[cfg(feature = "mod-suite")]
static HAS_LIVE_MOD_HOOKS: AtomicBool = AtomicBool::new(false);

/// Fast-path guard for `live_mod_bulk_record_set_block*` and
/// `live_mod_forge_on_block_set`: vanilla servers with no active mod suite and
/// no registered forges return in one relaxed atomic load instead of acquiring
/// multiple mutexes and reading chunks on every `set_block`.
#[cfg(feature = "mod-suite")]
static LIVE_MOD_BLOCK_HOOKS_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Fast-path guard for `live_mod_appleskin_sync`: mirrors `suite.active` so
/// vanilla servers do zero per-player per-tick locking when AppleSkin is not
/// active.
#[cfg(feature = "mod-suite")]
static LIVE_MOD_APPLESKIN_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Lock-free steady-state gates for the three per-tick bridge passes. Each
/// word packs a version in the upper bits and the active bit in bit zero.
/// Arming increments the version and sets the bit in one atomic CAS loop;
/// parking compare-exchanges the exact pre-scan word. A registration racing
/// the scan therefore either makes the scan observe work or changes the
/// version and refuses the park, closing the register-vs-park race without
/// adding mutexes or extra hot-path atomics. Each gate starts `1` exactly
/// once (version zero, active) so the first tick can inspect lazily-armed
/// state and park itself.
#[cfg(feature = "mod-suite")]
static LIVE_MOD_TICK_ACTIVE: AtomicU64 = AtomicU64::new(1);
#[cfg(feature = "mod-suite")]
static LIVE_CREATE_TICK_ACTIVE: AtomicU64 = AtomicU64::new(1);
#[cfg(feature = "mod-suite")]
static LIVE_CAP_BUS_ACTIVE: AtomicU64 = AtomicU64::new(1);

#[cfg(feature = "mod-suite")]
fn live_mod_gate_active(gate: &AtomicU64) -> bool {
    gate.load(Ordering::Acquire) & 1 != 0
}

#[cfg(feature = "mod-suite")]
fn live_mod_gate_arm(gate: &AtomicU64) {
    let _ = gate.try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
        Some(current.wrapping_add(2) | 1)
    });
}

#[cfg(feature = "mod-suite")]
fn live_mod_tick_arm() {
    live_mod_gate_arm(&LIVE_MOD_TICK_ACTIVE);
}

#[cfg(feature = "mod-suite")]
fn live_create_tick_arm() {
    live_mod_gate_arm(&LIVE_CREATE_TICK_ACTIVE);
}

#[cfg(feature = "mod-suite")]
fn live_cap_bus_arm() {
    live_mod_gate_arm(&LIVE_CAP_BUS_ACTIVE);
    live_mod_tick_arm();
}

#[cfg(feature = "mod-suite")]
fn live_mod_park_gate_when_idle(gate: &AtomicU64, word_before_scan: u64) {
    if word_before_scan & 1 != 0 {
        let _ = gate.compare_exchange(
            word_before_scan,
            word_before_scan & !1,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

/// Whether the armed suite can produce any event-hook work: lifted Mixin
/// bindings or verified `onDamage` handlers.
#[cfg(feature = "mod-suite")]
fn live_mod_suite_has_hooks(suite: &LiveModSuite) -> bool {
    suite.active && (!suite.lifted_hooks.is_empty() || !suite.damage_hooks.is_empty())
}

/// Recompute [`HAS_LIVE_MOD_HOOKS`], [`LIVE_MOD_APPLESKIN_ACTIVE`], and
/// [`LIVE_MOD_BLOCK_HOOKS_ACTIVE`] from the installed suite and forge table.
#[cfg(feature = "mod-suite")]
fn live_mod_refresh_hook_gate() {
    let (armed, suite_active) = {
        let suite = live_mod_suite().lock_unpoison();
        (live_mod_suite_has_hooks(&suite), suite.active)
    };
    let has_forges = !live_colossal_registry()
        .lock_unpoison()
        .forges
        .is_empty();
    HAS_LIVE_MOD_HOOKS.store(armed, Ordering::Relaxed);
    LIVE_MOD_APPLESKIN_ACTIVE.store(suite_active, Ordering::Relaxed);
    LIVE_MOD_BLOCK_HOOKS_ACTIVE.store(suite_active || has_forges, Ordering::Relaxed);
    if suite_active {
        live_mod_tick_arm();
    }
}

/// Snapshot of the automatically registered native mod bundles.
#[cfg(feature = "mod-suite")]
pub fn live_mod_unified_runtime() -> UnifiedModRuntime {
    live_mod_suite()
        .lock_unpoison()
        .unified
        .clone()
}

/// The only capabilities exposed to verified damage bytecode. Each method
/// receives a fresh host so that failures cannot leak partial mutations.
#[cfg(feature = "mod-suite")]
struct LiveModDamageHost {
    damage: f32,
    cancelled: bool,
}

#[cfg(feature = "mod-suite")]
impl SubsetVmHost for LiveModDamageHost {
    fn call(&mut self, kind: HostCallKind, args: &[VmValue]) -> Result<Option<VmValue>, VmError> {
        match (kind, args) {
            (HostCallKind::EventGetDamage, [VmValue::Ref(1)]) => {
                Ok(Some(VmValue::Float(self.damage)))
            }
            (HostCallKind::EventSetDamage, [VmValue::Ref(1), VmValue::Float(value)])
                if value.is_finite() && *value >= 0.0 =>
            {
                self.damage = *value;
                Ok(None)
            }
            (HostCallKind::EventCancel, [VmValue::Ref(1)]) => {
                self.cancelled = true;
                Ok(None)
            }
            (HostCallKind::EventIsCanceled, [VmValue::Ref(1)]) => {
                Ok(Some(VmValue::Int(i32::from(self.cancelled))))
            }
            (HostCallKind::EventSetCanceled, [VmValue::Ref(1), VmValue::Int(value)]) => {
                self.cancelled = *value != 0;
                Ok(None)
            }
            _ => Err(VmError::HostError(
                "unsupported damage event host call".into(),
            )),
        }
    }
}

/// Evaluate preverified onDamage methods in deterministic scan order, with
/// an independent fuel budget and atomic damage update per invocation.
/// Returns the (possibly rewritten) damage plus the sticky cancel flag —
/// `event.cancel()`/`event.setCanceled(true)` in any handler cancels the
/// whole hit.
#[cfg(feature = "mod-suite")]
fn live_mod_eval_damage_event(initial_damage: f32) -> (f32, bool) {
    if !initial_damage.is_finite() || initial_damage < 0.0 {
        return (initial_damage, false);
    }
    let suite = live_mod_suite().lock_unpoison();
    if !suite.active || suite.damage_hooks.is_empty() {
        return (initial_damage, false);
    }
    let mut damage = initial_damage;
    let mut cancelled = false;
    for method in &suite.damage_hooks {
        let mut host = LiveModDamageHost { damage, cancelled };
        match execute_verified_method(method, &[VmValue::Ref(1)], &mut host, DEFAULT_FUEL) {
            Ok(_) => {
                damage = host.damage;
                cancelled |= host.cancelled;
            }
            Err(error) => eprintln!("[live-mods] damage hook execution rejected: {error}"),
        }
    }
    (damage, cancelled)
}

/// Record a dispatch when a lifted binding subscribes to `hook`. Returns
/// whether the fast gate was armed, even without lifted bindings (verified
/// damage bytecode can be armed independently).
#[cfg(feature = "mod-suite")]
fn live_mod_fire_hook(hook: StandardEventHook) -> bool {
    if !HAS_LIVE_MOD_HOOKS.load(Ordering::Relaxed) {
        return false;
    }
    let subscribed = live_mod_suite()
        .lock_unpoison()
        .hook_bindings(hook)
        .next()
        .is_some();
    if subscribed {
        let mut suite = live_mod_suite().lock_unpoison();
        *suite.hook_fires.entry(hook).or_default() += 1;
    }
    true
}

/// Pre-damage dispatch wired into the real damage-application paths in
/// `combat_and_health.rs` (the `Entity.hurt` HEAD equivalent): fires the
/// lifted `EntityDamagePre` bindings, then runs the verified `onDamage`
/// handlers which may rewrite the amount (`event.setDamage`) or cancel the
/// hit (`event.cancel`). `Some(amount)` applies `amount`; `None` cancels —
/// vanilla and zero-mod servers pay exactly one relaxed atomic load.
#[cfg(feature = "mod-suite")]
fn live_mod_entity_damage_pre(amount: f32) -> Option<f32> {
    let damage = if live_mod_fire_hook(StandardEventHook::EntityDamagePre) {
        let (damage, cancelled) = live_mod_eval_damage_event(amount);
        if cancelled {
            return None;
        }
        damage
    } else {
        amount
    };
    // A mounted NeoForge adapter observes the same pre-absorption phase the
    // verified `onDamage` bytecode does, so a shim listener and a lifted
    // binding rewrite the hit in one order: bindings, then listeners.
    #[cfg(feature = "neoforge-events")]
    let damage = live_mod_dispatch_neoforge_living_damage_pre(damage)?;
    Some(damage)
}

/// Post `ServerTickEvent.Pre`/`Post` for the mounted NeoForge listener set and
/// commit whatever those listeners staged, through the same S1 commit path a
/// block-break callback uses (so a listener's guarded block write, CAS guard and
/// system message land exactly once, in tick order).
///
/// Returns whether an adapter answered at all. A server with no adapter mounted
/// or no tick listener registered pays one relaxed atomic load (~1 ns).
#[cfg(feature = "neoforge-events")]
fn live_mod_dispatch_server_tick(pre: bool) -> bool {
    let bit = if pre {
        java_compat::JAVA_EVENT_SERVER_TICK_PRE
    } else {
        java_compat::JAVA_EVENT_SERVER_TICK_POST
    };
    if !java_compat::has_event_bit(bit) {
        return false;
    }
    let Some(runtime) = java_compat::NEOFORGE.get() else {
        return false;
    };
    // First answered tick: the adapter is mounted, so its frozen registry
    // census is readable now and never changes again.
    #[cfg(feature = "mod-suite")]
    live_mod_install_registration_census_once();
    let phase = if pre { "pre" } else { "post" };
    let outcome = match runtime.server_tick(pre, true) {
        Ok(outcome) => outcome,
        Err(error) => {
            eprintln!("[live-mods] NeoForge {phase}-tick dispatch failed: {error}");
            return false;
        }
    };
    match java_compat::apply_s1_outcome(outcome) {
        Ok(report) => {
            deliver_neoforge_messages(None, report.system_messages);
            true
        }
        Err(error) => {
            eprintln!("[live-mods] NeoForge {phase}-tick outcome rejected: {error}");
            false
        }
    }
}

/// Post `LivingDamageEvent.Pre` for the mounted NeoForge listener set and return
/// the amount the listeners settled on. The event is not cancellable, so a hit
/// never disappears here; a dispatch failure or a rejected outcome keeps the
/// amount the caller brought, after logging why.
///
/// The hurt seam carries the reduced amount only, so the original and reduced
/// damage the event reports are both that amount — the shim never invents an
/// armour/enchantment split it cannot observe.
#[cfg(feature = "neoforge-events")]
fn live_mod_dispatch_neoforge_living_damage_pre(amount: f32) -> Option<f32> {
    if !java_compat::has_event_bit(java_compat::JAVA_EVENT_LIVING_DAMAGE_PRE) {
        return Some(amount);
    }
    let Some(runtime) = java_compat::NEOFORGE.get() else {
        return Some(amount);
    };
    let (damage, outcome) = match runtime.living_damage_pre(amount, amount) {
        Ok(dispatched) => dispatched,
        Err(error) => {
            eprintln!("[live-mods] NeoForge living-damage dispatch failed: {error}");
            return Some(amount);
        }
    };
    match java_compat::apply_s1_outcome(outcome) {
        Ok(report) => {
            deliver_neoforge_messages(None, report.system_messages);
            Some(damage)
        }
        Err(error) => {
            eprintln!("[live-mods] NeoForge living-damage outcome rejected: {error}");
            Some(amount)
        }
    }
}

/// A mod's `Level.explode(...)` request: the vanilla argument list, field for
/// field. `interaction` is the vanilla `ExplosionInteraction` name
/// (`none`/`block`/`mob`/`tnt`/`trigger`), so a mod names a *cause* and the
/// explosion gamerules decide what the blast does to blocks — a modded
/// explosive is not allowed to hand-pick a `BlockInteraction` or a griefing
/// boolean. `owner` is the entity the damage source credits, `direct` the
/// projectile/entity that caused it.
#[derive(Clone, Copy, Debug)]
pub struct LiveModExplosion {
    /// Raw dimension slot ([`DimId::raw`]).
    pub dim: u32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub power: f32,
    pub fire: bool,
    pub interaction: &'static str,
    pub owner: Option<i32>,
    pub direct: Option<i32>,
    pub damage_type: &'static str,
}

/// The bounded mod-facing explosion entry: `Level.explode` with the blast's own
/// argument shape, routed through the same owner vanilla TNT uses — the block
/// ray, the drop-decay gamerule mapping, entity damage (players and mobs), the
/// per-viewer knockback and the packet are the identical machinery. Returns
/// whether the blast ran; an unknown interaction name or inert power is refused
/// instead of exploding with invented semantics.
///
/// No `mod-suite` gate: the entry is the same call in every build, so a modded
/// explosive cannot diverge from vanilla TNT with the feature on or off. Builds
/// without a mod runtime simply never call it.
pub fn live_mod_explode(request: LiveModExplosion) -> bool {
    let Some(interaction) = explosion_interaction_named(request.interaction) else {
        eprintln!(
            "[live-mods] explosion refused: unknown interaction '{}'",
            request.interaction
        );
        return false;
    };
    let mut source = DamageSource::new(request.damage_type);
    if let Some(owner) = request.owner {
        source = source.with_cause(owner);
    }
    if let Some(direct) = request.direct {
        source = source.with_direct(direct);
    }
    explode_level(
        &ExplosionSpec::new(
            DimId::from_raw(request.dim),
            [request.x, request.y, request.z],
            request.power,
            interaction,
            source,
        )
        .with_fire(request.fire),
    )
}

// A mod loader owns the call side of `Level.explode`, so nothing in this
// crate invokes the entry; the pin keeps the published signature
// type-checked, the same contract the respawn `register_*` pins carry.
const _: fn(LiveModExplosion) -> bool = live_mod_explode;

/// Install an updated pot snapshot after an inventory, heat, or block event.
/// `dim` is the raw dimension slot ([`DimId::raw`]).
#[cfg(feature = "mod-suite")]
pub fn live_mod_set_cooking_pot(dim: u32, x: i32, y: i32, z: i32, pot: CookingPotState, tick: u64) {
    let dim = DimId::from_raw(dim);
    let mut suite = live_mod_suite().lock_unpoison();
    if suite.active {
        suite.set_cooking_pot((dim, x, y, z), pot, tick);
    }
}

/// Remove a broken pot and its scheduled wake-up, if any.
/// `dim` is the raw dimension slot ([`DimId::raw`]).
#[cfg(feature = "mod-suite")]
pub fn live_mod_remove_cooking_pot(dim: u32, x: i32, y: i32, z: i32) {
    let dim = DimId::from_raw(dim);
    let mut suite = live_mod_suite().lock_unpoison();
    if let Some(adapter) = suite.cooking_pots.remove(&(dim, x, y, z)) {
        if let Some(deadline) = adapter
            .lock_unpoison()
            .pot()
            .next_completion_tick
        {
            suite.cooking_deadlines.remove(&(deadline, dim, x, y, z));
        }
        // The pot's shared-bus endpoint dies with it — a Create duct can
        // never feed a phantom inventory.
        live_cap_unregister(dim, x, y, z);
    }
}

/// Wake only pots whose deadline is due. Empty or unheated pots perform no
/// per-tick work, irrespective of how many are registered.
#[cfg(feature = "mod-suite")]
fn live_mod_tick_cooking_pots(tick: u64) -> Vec<((DimId, i32, i32, i32), CookResult)> {
    let mut suite = live_mod_suite().lock_unpoison();
    if suite.active {
        suite.tick_cooking_pots(tick)
    } else {
        Vec::new()
    }
}

/// Execute cutting recipes discovered from base and unknown-addon JARs.
/// The live lookup surface runs the same arbitration `scan_mods_dir` set
/// up: the input is material-unified, the recipe conflict index arbitrates
/// overlaps deterministically, and only the winner's recipe executes when
/// it truly claims this input+tool — an addon can never shadow a canonical
/// recipe by scan order alone.
#[cfg(feature = "mod-suite")]
fn live_mod_cutting_board_use(item: &str, tool: &str, seed: u64) -> Option<CuttingOutcome> {
    let suite = live_mod_suite().lock_unpoison();
    if !suite.active {
        return None;
    }
    let canonical = suite
        .material_unifier
        .unify_item_id(item, &suite.unified_tags);
    let signature = InputSignature::machine("farmersdelight:cutting_board", &canonical);
    if let Some(winner) = suite.recipe_conflict_choice(signature) {
        if let Some(recipe) = suite
            .culinary
            .cutting_recipes
            .iter()
            .find(|recipe| recipe.id == winner)
        {
            if !recipe.ingredient.matches(&canonical, &suite.culinary.tags)
                || !recipe.tool.matches(tool, &suite.culinary.tags)
            {
                return None;
            }
            // Arbitration winner claims this slot: roll its weighted
            // outputs exactly once — the same rule `execute_cutting`
            // applies to its first match.
            let mut rng = megu_core::random::Xoroshiro128pp::new(seed);
            let outputs: Vec<(String, u16)> = recipe
                .results
                .iter()
                .filter(|out| out.chance >= 1.0 || rng.next_float() < out.chance)
                .map(|out| (out.item.clone(), out.count))
                .collect();
            if outputs.is_empty() {
                return None;
            }
            return Some(CuttingOutcome {
                recipe_id: recipe.id.clone(),
                outputs,
                sound: recipe.sound.clone(),
            });
        }
    }
    suite.culinary.execute_cutting(&canonical, tool, seed)
}
