// SPDX-License-Identifier: LGPL-3.0-or-later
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
    static BRIDGE: OnceLock<Mutex<LiveServerPerfBridge>> = OnceLock::new();
    BRIDGE.get_or_init(|| {
        Mutex::new(LiveServerPerfBridge {
            velocity: megu_core::server_perf_governors::VelocityViewGovernor::new(10),
            crowd: megu_core::server_perf_governors::CrowdTickGuard::default(),
        })
    })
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
        .lock()
        .unwrap_or_else(|e| e.into_inner());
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
        .lock()
        .unwrap_or_else(|e| e.into_inner());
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
                .lock()
                .unwrap_or_else(|e| e.into_inner())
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
