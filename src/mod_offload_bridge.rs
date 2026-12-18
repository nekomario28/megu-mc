// Production bridge between megu and the local mod-adapter crates.
//
// `include!`d into `main.rs` under `#[cfg(feature = "create-offload")]`, in the same
// flat root-scope style as `anticheat.rs`/`play_protocol.rs`, so the layers module
// graph is untouched: with the feature off nothing here is compiled or linked.
//
// Surfaces wired today:
//   * `mod_offload_tick` — one step per server tick from `game_tick`, driving
//     `CreateFactory` + `UniversalModRuntime` region budgets and translating
//     belt/contraption carry into exact `ac_note_carried_motion` grants so
//     anti-cheat never rubber-bands or false-flags fall damage on riders.
//   * `mod_offload_sync_antixray_tags` — folds `#c:ores`/`#forge:ores`/`#c:chests`/
//     `#forge:chests` (and name-heuristic) mod blocks into `hidden_extra()`, the
//     same anti-xray hidden set `refresh_hidden_tags_from_datapacks` feeds.
//     The sync runs automatically inside `enable_create`/`load_profiles`/
//     `declare_tag`, so loaded mod blocks protect against x-ray with no
//     manual second call; the free function stays for explicit re-syncs.
//   * `mod_offload_config_payloads` — deterministic Configuration-phase `0x07`
//     registry data and `neoforge:frozen_registry*` custom payloads, emitted only
//     while custom mod blocks are active so vanilla clients see nothing new.
//   * `mod_offload_save_bytes` / `mod_offload_load_bytes` — Save v2 persistence
//     for placed Create blocks and live contraptions, encoded in create-adapter's
//     deterministic binary wire style (BE scalars + VarInt counts + MC strings).

use create_adapter::blockstates::{core_create_registry, CreateBlockRegistry, CreateBlockRole};
use create_adapter::contraption_adapter::{
    is_immovable_block_id, ActorCell, ActorWorldEdit, ContraptionActor, ContraptionActorKind,
    ContraptionKind, ContraptionSnapshot, ContraptionStorage, ContraptionWorldQuery, CropCell,
    LiveContraption, StagedActorEditBatch, WorldBlockEdit, WorldItemDrop,
    DEFAULT_MAX_CONTRAPTION_BLOCKS,
};
#[cfg(test)]
use create_adapter::contraption_adapter::{ActorTickReport, ContraptionError, SuperGlueVolume};
use create_adapter::factory::{CreateFactory, DimBlockPos as ModBlockPos, KineticUpdateTag};
use create_adapter::offload_bridge::{AssemblyStress, OffloadBridge, OffloadBudget};
#[cfg(test)]
use create_adapter::offload_bridge::OffloadError;
use create_adapter::rail_network::TransitEvent as RailTransitEvent;
#[cfg(test)]
use create_adapter::neoforge_wire as create_wire;
use mod_adapter_core::block_behavior::{
    kinetic_from_properties, BehaviorProvenance, BlockBehaviorProfile, BlockBehaviorProfileSet,
};
use mod_adapter_core::blockstates::{PropertyDef, UniversalBlockRole, DEFAULT_BASE_STATE_ID};
use mod_adapter_core::neoforge_wire as mod_wire;
use mod_adapter_core::profile as mod_profile;
use mod_adapter_core::profile::{ModOffloadProfile, UniversalModRuntime};
// `mod-offload` is a dependency of this crate only under `mod-suite`
// (`create-offload` enables the two adapter crates alone), so the projection of
// the bridge's domain vocabulary onto the kernel router lives behind that cfg.
#[cfg(feature = "mod-suite")]
use mod_offload::kernel_router::{
    CapabilityFeature, GraphCapability, ModKernelRouter, RoutedBinding, RoutingBudget,
    UnroutedFeature,
};
#[cfg(feature = "mod-suite")]
use mod_offload::portal_link::PortalGateLink as ModOffloadPortalGateLink;

/// Protocol 767 Configuration clientbound Custom Payload packet id.
#[cfg(test)]
const CONFIG_CUSTOM_PAYLOAD_ID: u8 = 0x01;
/// Per-region work/time budget for one `mod_offload` tick step. The kernels are
/// sleeping schedulers: a region with nothing queued returns immediately, so the
/// bound only bites on genuinely busy modded factories.
const MOD_OFFLOAD_REGION_STEPS: usize = 1_024;
const MOD_OFFLOAD_REGION_US: u64 = 500;
/// Total block-visit work units one `mod_offload` tick may spend across
/// factory regions and contraption assemblies — a single shared budget so a
/// runaway modded factory can never starve the actor passes below it.
const MOD_OFFLOAD_MAX_WORK_UNITS: usize = 16_384;
/// Default contraption partition workers for the offload engine. The
/// deterministic fold is bit-identical for every worker count — this only
/// changes where the motion work executes, never what it produces.
const MOD_OFFLOAD_DEFAULT_WORKERS: usize = 4;

/// Save v2 bridge codec: `"MSMO"` + version byte, then create-adapter-style
/// deterministic fields (BE scalars, VarInt counts, MC strings).
const MOD_OFFLOAD_SAVE_MAGIC: [u8; 4] = *b"MSMO";
const MOD_OFFLOAD_SAVE_VERSION: u8 = 2;

/// A player riding an assembled contraption: `anchor` is their world-space point
/// rigidly attached to the contraption frame, updated every stepped tick.
#[derive(Clone, Copy, Debug)]
struct ContraptionRider {
    contraption: u32,
    anchor: [f64; 3],
}

/// Staged actor batch plus the world edits derived from each staged entry.
/// `None` means the edit could not resolve to a concrete world write and is
/// counted as failed during inventory commit.
#[derive(Clone, Debug)]
struct PendingActorBatch {
    contraption: u32,
    batch: StagedActorEditBatch,
}

// ---------- data-driven block behaviour classification ----------

/// The simulation graph one loaded block participates in.
///
/// The verdict comes from the block's own extracted facts — its blockstate
/// property table ([`kinetic_from_properties`]) and the role its mod's registry
/// or `ModOffloadProfile` declares — never from its namespace or its name, so a
/// `create:*` compressor and a `zzzmod:*` one classify identically.
///
/// This is the bridge's vocabulary. `MobGraphDomain::capability` projects it
/// onto `mod_offload::kernel_router::GraphDomain`, which is coarser: item
/// movement and address/stock routing are separate bridge domains but one
/// router domain (`Logistics`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum MobGraphDomain {
    /// Applies or accepts rotational stress on a kinetic network.
    Kinetic,
    /// Moves or stores fluid.
    Fluid,
    /// Carries items between endpoints.
    Item,
    /// Loads or supplies FE-style energy.
    Energy,
    /// Routes items by address or stock request instead of carrying them.
    Logistics,
}

/// Every fact this bridge has for one loaded block, merged from the tiers that
/// declare it: the Create registry (role plus harvested blockstate properties),
/// the universal runtime registry, and the loaded `ModOffloadProfile` manifests.
#[derive(Clone, Debug, Default)]
struct MobBlockFacts {
    /// Blockstate property table the block's own data declares.
    properties: Vec<PropertyDef>,
    /// Create-tier role, when the Create registry declares this block.
    create_role: Option<CreateBlockRole>,
    /// Universal-tier role, when a profile or the universal runtime does.
    universal_role: Option<UniversalBlockRole>,
}

impl MobBlockFacts {
    /// Domains the block's own facts select, ascending. Both role matches are
    /// exhaustive on purpose: a new role variant has to state its domains
    /// instead of silently inheriting `Decorative`'s empty set.
    fn domains(&self) -> BTreeSet<MobGraphDomain> {
        let mut domains = BTreeSet::new();
        match self.create_role {
            Some(
                CreateBlockRole::Shaft
                | CreateBlockRole::Cogwheel
                | CreateBlockRole::LargeCogwheel
                | CreateBlockRole::Gearbox
                | CreateBlockRole::Clutch
                | CreateBlockRole::Gearshift
                | CreateBlockRole::Generator { .. }
                | CreateBlockRole::StressConsumer,
            ) => {
                domains.insert(MobGraphDomain::Kinetic);
            }
            Some(CreateBlockRole::Belt | CreateBlockRole::Transport) => {
                domains.insert(MobGraphDomain::Item);
                domains.insert(MobGraphDomain::Logistics);
            }
            Some(CreateBlockRole::Processor) => {
                domains.insert(MobGraphDomain::Item);
            }
            Some(
                CreateBlockRole::FluidPipe
                | CreateBlockRole::FluidPump
                | CreateBlockRole::FluidTank,
            ) => {
                domains.insert(MobGraphDomain::Fluid);
            }
            // A contraption anchor glues blocks into a moving frame but hosts
            // no graph of its own; a sensor publishes readings into its owner.
            Some(
                CreateBlockRole::ContraptionAnchor
                | CreateBlockRole::Sensor
                | CreateBlockRole::Decorative,
            )
            | None => {}
        }
        match self.universal_role {
            Some(UniversalBlockRole::TransportPipe) => {
                domains.insert(MobGraphDomain::Item);
                domains.insert(MobGraphDomain::Logistics);
            }
            Some(UniversalBlockRole::Processor) => {
                domains.insert(MobGraphDomain::Item);
            }
            Some(
                UniversalBlockRole::FluidPipe
                | UniversalBlockRole::FluidTank
                | UniversalBlockRole::FluidPump,
            ) => {
                domains.insert(MobGraphDomain::Fluid);
            }
            Some(
                UniversalBlockRole::NetworkCable
                | UniversalBlockRole::NetworkGenerator
                | UniversalBlockRole::NetworkConsumer,
            ) => {
                domains.insert(MobGraphDomain::Energy);
            }
            Some(UniversalBlockRole::ContraptionAnchor | UniversalBlockRole::Decorative) | None => {
            }
        }
        // A block that declares kinetic coefficients in its own blockstate table
        // is on a kinetic graph whatever its tier calls it.
        if kinetic_from_properties(&self.properties).is_some() {
            domains.insert(MobGraphDomain::Kinetic);
        }
        domains
    }

    /// `true` when the block's own role makes it glue every face-adjacent
    /// neighbour into a contraption with no Super Glue.
    fn glues_neighbors(&self) -> bool {
        matches!(self.create_role, Some(CreateBlockRole::ContraptionAnchor))
            || matches!(
                self.universal_role,
                Some(UniversalBlockRole::ContraptionAnchor)
            )
    }

    /// The extracted behaviour profile these facts produce for `block_id`.
    fn profile(&self, block_id: &str) -> BlockBehaviorProfile {
        let mut profile = BlockBehaviorProfile::new(block_id);
        if let Some(kinetic) = kinetic_from_properties(&self.properties) {
            profile.kinetic = Some(kinetic);
            profile
                .provenance
                .insert("kinetic", BehaviorProvenance::Datastate);
        }
        profile
    }
}

/// Kernel-router state for the classified domains: the routes this bridge
/// registered and the nodes the router advanced. Present only where
/// `mod-offload` is a dependency of this crate (feature `mod-suite`).
#[cfg(feature = "mod-suite")]
#[derive(Default)]
struct MobKernelRouting {
    router: ModKernelRouter,
    /// Routes registered by the last classification, canonical order.
    routed: Vec<RoutedBinding>,
    /// Features the router refused, with the reason it gave.
    unrouted: Vec<UnroutedFeature>,
    /// Routed kernel nodes advanced since boot.
    nodes_ticked: u64,
}

#[cfg(feature = "mod-suite")]
impl MobGraphDomain {
    /// The capability flags this domain sets on the router's own capability
    /// record. The router derives the kernel target from them
    /// ([`GraphCapability::kernels`]), so this is a projection of the bridge's
    /// vocabulary and never a second classification.
    fn capability(self) -> GraphCapability {
        match self {
            Self::Kinetic => GraphCapability {
                kinetic_stress: true,
                ..GraphCapability::default()
            },
            Self::Fluid => GraphCapability {
                fluid_pressure: true,
                ..GraphCapability::default()
            },
            Self::Item => GraphCapability {
                item_transport: true,
                ..GraphCapability::default()
            },
            Self::Energy => GraphCapability {
                energy_fe: true,
                ..GraphCapability::default()
            },
            Self::Logistics => GraphCapability {
                address_routing: true,
                stock_requests: true,
                ..GraphCapability::default()
            },
        }
    }
}

#[cfg(feature = "mod-suite")]
impl MobKernelRouting {
    /// Register one `CapabilityFeature` per (block, domain) and keep the
    /// report. The budget scales with the feature count, so a large mod pack
    /// routes every block it declares instead of tripping a fixed ceiling.
    fn register(&mut self, groups: Vec<(String, Vec<CapabilityFeature>)>) {
        let total: usize = groups.iter().map(|(_, features)| features.len()).sum();
        let budget = RoutingBudget {
            max_features_per_mod: total.max(1),
            max_total_routes: total.saturating_mul(8).max(1),
            max_nodes_per_tick: MOD_OFFLOAD_MAX_WORK_UNITS,
        };
        for (mod_id, features) in groups {
            match self.router.register_capabilities(&mod_id, features, budget) {
                Ok(report) => {
                    self.routed.extend(report.routed);
                    self.unrouted.extend(report.unrouted_features);
                }
                Err(error) => {
                    eprintln!("[mod-offload] kernel routing for {mod_id:?} refused: {error:?}")
                }
            }
        }
        self.routed.sort_by(|a, b| {
            (&a.mod_id, &a.feature_id, a.target).cmp(&(&b.mod_id, &b.feature_id, b.target))
        });
    }

    /// Per-tick budget for the routed kernels: the same block-visit allowance
    /// the factory and contraption passes share.
    fn tick_budget() -> RoutingBudget {
        RoutingBudget {
            max_features_per_mod: 0,
            max_total_routes: 0,
            max_nodes_per_tick: MOD_OFFLOAD_MAX_WORK_UNITS,
        }
    }
}

/// The published JAR-first modded block table, when a `MEGU_MODS_DIR` scan
/// produced one (feature `mod-suite`). Under `create-offload` alone nothing
/// publishes that table, so the bridge anchors on the Create catalog it owns.
fn mob_jar_first_block_registry() -> Option<Arc<CreateBlockRegistry>> {
    #[cfg(feature = "mod-suite")]
    {
        live_mod_block_registry()
    }
    #[cfg(not(feature = "mod-suite"))]
    {
        None
    }
}

/// Namespace half of a block id, used only to group routes per mod — never as a
/// classification input.
fn mob_namespace(block_id: &str) -> &str {
    block_id
        .split_once(':')
        .map(|(ns, _)| ns)
        .unwrap_or(block_id)
}

/// The vanilla `StickyBlock` family, which glues neighbours into a contraption.
///
/// Debt, not parity: vanilla owns this in code (`SlimeBlock`/`HoneyBlock`
/// implement `StickyBlock`), and `assets/block_behaviour_facts_1211.json` — the
/// pinned extractor's block column — carries `pushReaction`, `instrument`,
/// block-entity type and container slots only, with no adhesion column to read.
/// The same two rows are what `src/redstone.rs`'s `RsSticky` owner carries. It
/// stays vanilla-only on purpose: a mod's glue block declares
/// `contraption_anchor` in its own profile, so no mod id is ever named here.
fn mob_vanilla_glue_block(block_id: &str) -> bool {
    matches!(block_id, "minecraft:slime_block" | "minecraft:honey_block")
}

/// Everything the feature-gated mod offload owns at runtime. Constructed empty;
/// `has_work`/`mod_blocks_active` stay false until `MEGU_MOD_OFFLOAD` (or a
/// test) opts pieces in, keeping untouched vanilla connections and worlds at
/// literally zero bridge cost.
struct ModOffloadBridge {
    /// Parallel offload engine: owns the flagship `CreateFactory` (built on
    /// `enable_create`, so an empty bridge carries no registry) and the
    /// region-partitioned contraption assemblies its parallel scheduler steps.
    offload: OffloadBridge,
    /// Declarative universal runtime, present iff profiles loaded cleanly.
    universal: Option<UniversalModRuntime>,
    /// Profiles `load_profiles` accepted (kept for config payload parity).
    profiles: Vec<ModOffloadProfile>,
    /// Extracted per-block behaviour facts for every loaded block, derived from
    /// the registries' own property tables when this bridge classifies them.
    behavior: BlockBehaviorProfileSet,
    /// `block id -> the domains its own facts select`, in block id order. Only
    /// blocks whose facts selected at least one domain appear; a decorative
    /// block is absent rather than mapped to an invented one.
    block_domains: BTreeMap<String, BTreeSet<MobGraphDomain>>,
    /// Blocks that glue every face-adjacent neighbour into a contraption.
    glue_blocks: BTreeSet<String>,
    /// Kernel routes for the classified domains (feature `mod-suite`).
    #[cfg(feature = "mod-suite")]
    routing: MobKernelRouting,
    /// Portal gates this seam registered, keyed by gate id (feature
    /// `mod-suite`). The bridge's own record: a factory (re)built by
    /// `enable_create` or a save restore re-learns every live aperture from
    /// it instead of silently starting with an empty gate table.
    #[cfg(feature = "mod-suite")]
    portal_gates: BTreeMap<u64, ModOffloadPortalGateLink>,
    /// Cached `state_count` of the Create registry so `universal` state IDs can
    /// reserve space deterministically even before `create` exists.
    create_state_count: Option<u32>,
    /// Create blocks this bridge placed, so Save v2 can rebuild the kinetic
    /// network: `pos -> state_id` in the *current* runtime's IDs; persisted as
    /// canonical strings so a reordered registry remaps cleanly.
    placed_create: BTreeMap<ModBlockPos, u32>,
    /// Stress spec per registered assembly, preserved across the
    /// unregister/re-register cycle every mutable contraption access performs.
    assembly_stress: BTreeMap<u32, AssemblyStress>,
    next_contraption_id: u32,
    contraption_riders: BTreeMap<i32, ContraptionRider>,
    /// eid -> exact per-tick carry velocity while riding a belt/conveyor.
    belt_riders: BTreeMap<i32, [f64; 3]>,
    /// Loaded `#tag` -> member block ids (mod or vanilla), e.g. from mod jars.
    tag_members: BTreeMap<String, BTreeSet<String>>,
    /// Custom (non-vanilla) state IDs the anti-xray sync decided to hide.
    mod_state_ids: BTreeSet<u32>,
    /// Partition workers handed to `OffloadBudget::with_workers`; the fold is
    /// bit-identical for every count.
    offload_workers: usize,
    /// Ticks actually stepped — the empty bridge must never tick (test evidence).
    ticks_stepped: u64,
    /// Actor world edits committed through the CAS write path — live proof the
    /// returned `WorldBlockEdit`s are applied, never discarded.
    world_block_edits_applied: u64,
    /// Coalesced kinetic UpdateTag deltas emitted since boot.
    kinetic_updates_emitted: u64,
    /// Ticks that produced no step output at all.
    idle_ticks_skipped: u64,
    /// Actor batches awaiting external world application. Production commits
    /// these only after the process-wide bridge mutex has been released.
    pending_actor_batches: Vec<PendingActorBatch>,
    /// Committed overflow drops not yet drained by the entity/wire layer.
    committed_actor_drops: Vec<WorldItemDrop>,
}

/// Deterministic summary of one [`ModOffloadBridge::step_tick`]: every output
/// the engine produced this tick folded into one value so nothing the factory,
/// the universal runtime, or the contraption actors computed is silently
/// discarded.
#[derive(Clone, Debug, Default)]
struct BridgeTickOutput {
    /// Factory regions that produced step output this tick.
    factory_regions: usize,
    /// Factory batch records exported this tick (S5-frame payloads).
    factory_records: usize,
    /// Universal-runtime regions that produced step output this tick.
    universal_regions: usize,
    /// Coalesced kinetic RPM/stress UpdateTag deltas drained after the step,
    /// in canonical `DimBlockPos` order.
    kinetic_updates: Vec<(ModBlockPos, KineticUpdateTag)>,
    /// Assemblies the budget scan actually stepped this tick.
    assemblies_stepped: usize,
    /// Eligible assemblies deferred by the work-unit budget (retried later).
    assemblies_deferred: usize,
    /// Assemblies frozen by overstress, halt latch, or over-budget cost.
    assemblies_stopped: usize,
    /// Work units the engine consumed this tick.
    work_units_used: usize,
    /// Actor edits committed into the live world this tick.
    world_block_edits: Vec<WorldBlockEdit>,
    /// Parallel grouped view of actor world edits, including unresolved
    /// entries as `None`; used only for transactional external application.
    actor_edit_groups: Vec<Vec<Option<WorldBlockEdit>>>,
    /// Items ejected by full onboard storage — reported, never silently lost.
    item_drops: Vec<WorldItemDrop>,
    /// Rail signal/station/render lifecycle events emitted this tick.
    rail_events: Vec<RailTransitEvent>,
    /// Orbital transfer commits drained this tick (single-owner handoff).
    orbital_transfer_commits: Vec<create_adapter::orbital::OrbitalTransferCommit>,
    /// The engine's deterministic post-tick digest.
    digest: u64,
    /// Fail-closed step error, if the engine refused the tick.
    error: Option<String>,
}

impl BridgeTickOutput {
    /// Whether this tick produced any observable work at all.
    fn did_any_work(&self) -> bool {
        self.factory_regions > 0
            || self.factory_records > 0
            || self.universal_regions > 0
            || self.assemblies_stepped > 0
            || !self.kinetic_updates.is_empty()
            || !self.world_block_edits.is_empty()
            || !self.item_drops.is_empty()
            || !self.rail_events.is_empty()
            || !self.orbital_transfer_commits.is_empty()
    }
}

/// Zero-stress spec for assemblies registered without an explicit budget.
fn mob_zero_stress() -> AssemblyStress {
    AssemblyStress {
        capacity: 0.0,
        consumption: 0.0,
    }
}

/// Map an offload-engine registration failure onto the public contraption
/// error surface — fail closed, never a half-registered assembly.
#[cfg(test)]
fn mob_offload_err(err: OffloadError) -> ContraptionError {
    match err {
        OffloadError::AssemblyTooLarge { count, limit, .. } => {
            ContraptionError::TooLarge { count, limit }
        }
        other => ContraptionError::CorruptSnapshot(format!("offload register: {other:?}")),
    }
}

impl ModOffloadBridge {
    fn new() -> Self {
        Self {
            offload: OffloadBridge::new(),
            universal: None,
            profiles: Vec::new(),
            behavior: BlockBehaviorProfileSet::new(),
            block_domains: BTreeMap::new(),
            glue_blocks: BTreeSet::new(),
            #[cfg(feature = "mod-suite")]
            routing: MobKernelRouting::default(),
            #[cfg(feature = "mod-suite")]
            portal_gates: BTreeMap::new(),
            create_state_count: None,
            placed_create: BTreeMap::new(),
            assembly_stress: BTreeMap::new(),
            next_contraption_id: 1,
            contraption_riders: BTreeMap::new(),
            belt_riders: BTreeMap::new(),
            tag_members: BTreeMap::new(),
            mod_state_ids: BTreeSet::new(),
            offload_workers: MOD_OFFLOAD_DEFAULT_WORKERS,
            ticks_stepped: 0,
            world_block_edits_applied: 0,
            kinetic_updates_emitted: 0,
            idle_ticks_skipped: 0,
            pending_actor_batches: Vec::new(),
            committed_actor_drops: Vec::new(),
        }
    }

    /// `MEGU_MOD_OFFLOAD` (comma list): `create` arms the flagship adapter;
    /// `universal`/`all` loads the built-in reference profiles; `ae2`, `mekanism`
    /// and `pipez` load single reference profiles. Absent/empty means a fully
    /// vanilla server with zero mod-offload surface.
    fn from_env() -> Self {
        let mut bridge = Self::new();
        let Ok(spec) = std::env::var("MEGU_MOD_OFFLOAD") else {
            return bridge;
        };
        let mut profiles: Vec<ModOffloadProfile> = Vec::new();
        for token in spec.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            match token {
                "create" => bridge.enable_create(),
                "universal" | "all" => profiles.extend(mod_profile::builtin_reference_profiles()),
                "ae2" => profiles.push(mod_profile::ae2_class_profile()),
                "mekanism" => profiles.push(mod_profile::mekanism_class_profile()),
                "pipez" => profiles.push(mod_profile::pipez_class_profile()),
                other => eprintln!("[mod-offload] ignoring unknown MEGU_MOD_OFFLOAD token {other:?}"),
            }
        }
        if !profiles.is_empty() {
            if let Err(err) = bridge.load_profiles(profiles) {
                eprintln!("[mod-offload] reference profiles failed to build: {err:?}");
            }
        }
        bridge
    }

    fn create_registry(&self) -> Option<&CreateBlockRegistry> {
        self.offload.factory().map(CreateFactory::registry)
    }

    /// Build the flagship Create registry + factory if not already present.
    /// Assemblies only register after the factory arms the engine, so the swap
    /// below can never drop a live contraption — the drain is belt-and-braces
    /// in case a future caller ever violates that invariant.
    fn enable_create(&mut self) {
        if self.offload.factory().is_some() {
            return;
        }
        if Self::live_factory_owns_create_cells() {
            // Keep the registry-carrying shell for contraption codecs, but the
            // placement path above refuses every world cell while the live
            // mod-suite runtime is armed. An empty shell owns no position, so
            // there is still exactly one positional Create factory owner.
            self.offload
                .replace_factory(CreateFactory::new(core_create_registry(DEFAULT_BASE_STATE_ID)));
            // The shell still carries the registry the contraption codecs and the
            // block classification read, so classify against it.
            self.classify_loaded_blocks();
            self.replay_portal_gates();
            return;
        }
        let parked: Vec<LiveContraption> = self
            .offload
            .assembly_ids()
            .collect::<Vec<_>>()
            .into_iter()
            .filter_map(|id| self.offload.unregister_contraption(id))
            .collect();
        self.offload = OffloadBridge::with_factory(CreateFactory::new(
            core_create_registry(DEFAULT_BASE_STATE_ID),
        ));
        for contraption in parked {
            let stress = self
                .assembly_stress
                .get(&contraption.id)
                .copied()
                .unwrap_or_else(mob_zero_stress);
            let _ = self.offload.register_contraption(contraption, stress);
        }
        // Freshly armed mod block space declares its own roles and blockstate
        // facts: classify and route it before the anti-xray fold reads it.
        self.classify_loaded_blocks();
        // Freshly armed mod block space may already match the anti-xray
        // tag/name rules declared so far — fold it in immediately.
        self.sync_antixray_tags();
        // A gate registered before this factory existed joins its kinetic
        // coupling now, not on the next gate event.
        self.replay_portal_gates();
    }

    /// Run `f` on the live assembly `id`, preserving its stress budget across
    /// the unregister/re-register cycle the engine requires for `&mut` access.
    /// `None` when `id` is unknown.
    fn with_contraption<R>(
        &mut self,
        id: u32,
        f: impl FnOnce(&mut LiveContraption) -> R,
    ) -> Option<R> {
        let mut contraption = self.offload.unregister_contraption(id)?;
        let out = f(&mut contraption);
        let stress = self
            .assembly_stress
            .get(&id)
            .copied()
            .unwrap_or_else(mob_zero_stress);
        let _ = self.offload.register_contraption(contraption, stress);
        Some(out)
    }

    /// State ID space after the (always reserved) modded block states, so the
    /// universal runtime's IDs are deterministic and never collide with a block
    /// state the server already handed out.
    ///
    /// The authoritative table is the JAR-first registry a `MEGU_MODS_DIR` scan
    /// published (`live_mod_block_registry`) — it holds every block a loaded
    /// jar declared, not the 31-block built-in Create catalog. Anchoring on the
    /// catalog alone handed universal state IDs that the JAR table had already
    /// assigned, so the catalog is only the fallback for a bridge with no jar
    /// authority at all. Which table answered is logged, never silent.
    fn universal_base(&mut self) -> u32 {
        if let Some(jar) = mob_jar_first_block_registry() {
            let count = jar.state_count() as u32;
            eprintln!(
                "[mod-offload] universal base: JAR-first modded table, {count} states after {DEFAULT_BASE_STATE_ID}"
            );
            return DEFAULT_BASE_STATE_ID + count;
        }
        let count = match self.create_registry() {
            Some(reg) => reg.state_count() as u32,
            None => *self.create_state_count.get_or_insert_with(|| {
                core_create_registry(DEFAULT_BASE_STATE_ID).state_count() as u32
            }),
        };
        eprintln!(
            "[mod-offload] universal base: no published JAR table, {count} catalog states after {DEFAULT_BASE_STATE_ID}"
        );
        DEFAULT_BASE_STATE_ID + count
    }

    /// Load declarative universal profiles; the runtime is only installed when
    /// every profile builds, so a bad manifest can never leave a half-loaded
    /// adapter visible to config payloads.
    fn load_profiles(
        &mut self,
        profiles: Vec<ModOffloadProfile>,
    ) -> Result<(), mod_adapter_core::blockstates::RegistryError> {
        let base = self.universal_base();
        let runtime = UniversalModRuntime::from_profiles(base, &profiles)?;
        self.universal = Some(runtime);
        self.profiles = profiles;
        // The freshly declared block space selects its own graph domains; route
        // them now so the kernels are live on the first tick after a load.
        self.classify_loaded_blocks();
        // Loaded mod blocks may sit under already-declared `#c:ores`/
        // `#forge:chests` tags or match the ore/chest/barrel name heuristic:
        // hide them against x-ray now, not on some later manual sync.
        self.sync_antixray_tags();
        Ok(())
    }

    /// Every fact this bridge holds per loaded block, keyed by block id and
    /// merged from the tiers that declare the block: the Create registry (role
    /// plus harvested blockstate properties), the universal runtime registry,
    /// and the loaded `ModOffloadProfile` manifests.
    fn block_facts(&self) -> BTreeMap<String, MobBlockFacts> {
        let mut facts: BTreeMap<String, MobBlockFacts> = BTreeMap::new();
        if let Some(reg) = self.create_registry() {
            for def in reg.blocks() {
                let entry = facts.entry(def.id.clone()).or_default();
                entry.create_role = Some(def.role);
                if !def.properties.is_empty() {
                    entry.properties = def.properties.clone();
                }
            }
        }
        for profile in &self.profiles {
            for def in &profile.blocks {
                let entry = facts.entry(def.id.clone()).or_default();
                entry.universal_role = Some(def.role);
                if entry.properties.is_empty() && !def.properties.is_empty() {
                    entry.properties = def.properties.clone();
                }
            }
        }
        if let Some(universal) = &self.universal {
            for def in universal.registry().blocks() {
                let entry = facts.entry(def.id.clone()).or_default();
                entry.universal_role = Some(def.role);
                if entry.properties.is_empty() && !def.properties.is_empty() {
                    entry.properties = def.properties.clone();
                }
            }
        }
        facts
    }

    /// Re-derive the per-block domain map, the extracted behaviour profile set
    /// and the contraption-glue set from the currently loaded block tables, then
    /// route the domains into universal kernels.
    ///
    /// This is the only place a block's domains are decided, so a registry swap
    /// (JAR publish, profile load, catalog arm) can never leave a stale
    /// classification behind. Returns the number of blocks that selected at
    /// least one domain.
    fn classify_loaded_blocks(&mut self) -> usize {
        // A JAR table published *after* the profiles loaded leaves the universal
        // runtime anchored below it, so its state IDs would overlap the JAR's own
        // block states. Re-anchoring is the loader's call (it owns the scan and the
        // profile load), so surface the overlap instead of letting it stay silent.
        if let (Some(jar), Some(universal)) = (mob_jar_first_block_registry(), &self.universal) {
            let anchor = DEFAULT_BASE_STATE_ID + jar.state_count() as u32;
            let anchored_at = universal.registry().base_state_id();
            if anchored_at < anchor {
                eprintln!(
                    "[mod-offload] universal runtime anchored at {anchored_at}, below the \
                     published JAR table's {anchor}: reload profiles after the mod scan"
                );
            }
        }
        let facts = self.block_facts();
        let mut behavior = BlockBehaviorProfileSet::new();
        let mut block_domains: BTreeMap<String, BTreeSet<MobGraphDomain>> = BTreeMap::new();
        let mut glue_blocks: BTreeSet<String> = BTreeSet::new();
        for (block_id, block) in &facts {
            if block.glues_neighbors() || mob_vanilla_glue_block(block_id) {
                glue_blocks.insert(block_id.clone());
            }
            let domains = block.domains();
            if !domains.is_empty() {
                block_domains.insert(block_id.clone(), domains);
            }
            behavior.insert(block.profile(block_id));
        }
        let routed = block_domains.len();
        self.behavior = behavior;
        self.block_domains = block_domains;
        self.glue_blocks = glue_blocks;
        self.route_block_domains();
        let mut per_domain = [0usize; 5];
        for domains in self.block_domains.values() {
            for domain in domains {
                per_domain[*domain as usize] += 1;
            }
        }
        if routed > 0 || !self.glue_blocks.is_empty() {
            let provenance = self.behavior.provenance_summary();
            eprintln!(
                "[mod-offload] block behaviour: {routed} routed blocks \
                 (kinetic {}, fluid {}, item {}, energy {}, logistics {}), \
                 {} glue blocks, {} profiles by provenance {:?}",
                per_domain[MobGraphDomain::Kinetic as usize],
                per_domain[MobGraphDomain::Fluid as usize],
                per_domain[MobGraphDomain::Item as usize],
                per_domain[MobGraphDomain::Energy as usize],
                per_domain[MobGraphDomain::Logistics as usize],
                self.glue_blocks.len(),
                self.behavior.len(),
                provenance,
            );
        }
        routed
    }

    /// Route the classified domains into universal kernels, one
    /// `CapabilityFeature` per (block, domain), grouped by the block's namespace
    /// only so the router can budget per mod. The routing verdict itself reads
    /// the capability flags alone, so two mods declaring identical facts get
    /// identical kernels whatever they are called.
    #[cfg(feature = "mod-suite")]
    fn route_block_domains(&mut self) {
        let mut groups: BTreeMap<String, Vec<CapabilityFeature>> = BTreeMap::new();
        for (block_id, domains) in &self.block_domains {
            for domain in domains {
                groups
                    .entry(mob_namespace(block_id).to_string())
                    .or_default()
                    .push(CapabilityFeature {
                        feature_id: block_id.clone(),
                        capability: domain.capability(),
                    });
            }
        }
        self.routing = MobKernelRouting::default();
        self.routing.register(groups.into_iter().collect());
        if !self.routing.unrouted.is_empty() {
            eprintln!(
                "[mod-offload] kernel routing left {} features unrouted: {:?}",
                self.routing.unrouted.len(),
                self.routing.unrouted
            );
        }
    }

    /// Without `mod-offload` there is no kernel router to project onto; the
    /// domain map above is still the classification of record.
    #[cfg(not(feature = "mod-suite"))]
    fn route_block_domains(&mut self) {}

    /// Hand every gate this seam registered to the factory that was just
    /// (re)built — `enable_create` arming or a save restore swapping it. The
    /// links were validated at upsert and a fresh table has room for all of
    /// them, so a refusal cannot happen; the returned diffs need no handling
    /// because `place_block` already coalesced them into the factory's update
    /// batch for the next tick to drain. Gate-id order keeps the replay
    /// deterministic.
    #[cfg(feature = "mod-suite")]
    fn replay_portal_gates(&mut self) {
        let gates: Vec<ModOffloadPortalGateLink> = self.portal_gates.values().copied().collect();
        if let Some(factory) = self.offload.factory_mut() {
            for link in gates {
                let _ = factory.upsert_portal_gate(link);
            }
        }
    }

    /// Without `mod-offload` there is no portal-link table to replay; gates
    /// only exist under `mod-suite`.
    #[cfg(not(feature = "mod-suite"))]
    fn replay_portal_gates(&mut self) {}

    /// Anything worth ticking or syncing. The empty bridge is a zero-cost no-op.
    fn has_work(&self) -> bool {
        self.offload.factory().is_some()
            || self.universal.is_some()
            || self.offload.assembly_count() > 0
            || self.offload.orbital_ship_count() > 0
            || !self.offload.rail_network().trains.is_empty()
            || !self.contraption_riders.is_empty()
            || !self.belt_riders.is_empty()
    }

    /// Custom mod block space is live: config-phase payloads exist only now.
    fn mod_blocks_active(&self) -> bool {
        self.offload.factory().is_some() || self.universal.is_some()
    }

    /// State Save v2 must carry: placed Create blocks and live contraptions.
    /// Riders, tag caches and the universal runtime are re-derived at boot or
    /// next tick, so an otherwise-empty bridge still emits zero trailer bytes.
    fn has_persistent_state(&self) -> bool {
        !self.placed_create.is_empty()
            || self.offload.assembly_count() > 0
            || !self.offload.rail_network().trains.is_empty()
            || !self.offload.rail_network().graph.edges.is_empty()
    }

    /// Whether the live mod-suite runtime is the authoritative Create factory
    /// owner in this process. When it is, the offload bridge still owns
    /// contraption motion and rail state, but must not mirror world cells into
    /// a second factory: one position, one kinetic owner.
    fn live_factory_owns_create_cells() -> bool {
        #[cfg(feature = "mod-suite")]
        {
            crate::block_registry::live_create_enabled()
        }
        #[cfg(not(feature = "mod-suite"))]
        {
            false
        }
    }

    /// Place a Create block through the bridge so Save v2 can rebuild the same
    /// kinetic network after a reload. The returned UpdateTags wake exactly the
    /// regions whose topology changed; untouched regions stay fingerprint-gated.
    fn place_create_block(
        &mut self,
        pos: ModBlockPos,
        state_id: u32,
    ) -> Vec<KineticUpdateTag> {
        if Self::live_factory_owns_create_cells() {
            return Vec::new();
        }
        self.enable_create();
        let factory = self.offload.factory_mut().expect("enable_create just ran");
        // The offload trailer is name-based. A universal/addon high-range
        // state that is not in the Create registry can never be encoded or
        // restored here, so it must not enter either authoritative map.
        if factory.registry().state(state_id).is_none()
            || factory.registry().block_def_for_state(state_id).is_none()
        {
            return Vec::new();
        }
        self.placed_create.insert(pos, state_id);
        factory.place_block(pos, state_id)
    }

    fn remove_create_block(&mut self, pos: ModBlockPos) -> Vec<KineticUpdateTag> {
        self.placed_create.remove(&pos);
        match self.offload.factory_mut() {
            Some(factory) => factory.remove_block(pos),
            None => Vec::new(),
        }
    }

    /// Assemble a world region into a live contraption; the returned world edits
    /// are for the caller to commit (remove the swept blocks).
#[cfg(test)]
    fn assemble_contraption(
        &mut self,
        dim: DimId,
        anchor: [i32; 3],
        seed: [i32; 3],
        attached_blocks: &BTreeMap<[i32; 3], u32>,
        kind: ContraptionKind,
    ) -> Result<(u32, Vec<WorldBlockEdit>), ContraptionError> {
        self.enable_create();
        let id = self.next_contraption_id;
        self.next_contraption_id += 1;
        let (contraption, edits) = LiveContraption::assemble_from_world(
            id,
            dim.raw() as i32,
            anchor,
            seed,
            attached_blocks,
            kind,
            DEFAULT_MAX_CONTRAPTION_BLOCKS,
        )?;
        self.offload
            .register_contraption(contraption, mob_zero_stress())
            .map_err(mob_offload_err)?;
        Ok((id, edits))
    }

    /// Assemble only blocks joined through Super Glue or a radial glue block.
    ///
    /// Both predicates come from the loaded data: adhesion from the block's own
    /// declared `contraption_anchor` role (`Self::classify_loaded_blocks`), and
    /// immovability from the block's extracted `strength(-1)`/`PushReaction.IGNORE` facts
    /// (`BlockBehaviorProfile::is_immovable`) with the pinned policy rows as the
    /// fallback. No block name — and no mod namespace — decides either.
    #[allow(clippy::too_many_arguments)]
#[cfg(test)]
    fn assemble_contraption_with_glue(
        &mut self,
        dim: DimId,
        anchor: [i32; 3],
        seed: [i32; 3],
        world_blocks: &BTreeMap<[i32; 3], (u32, String)>,
        glue: &SuperGlueVolume,
        kind: ContraptionKind,
    ) -> Result<(u32, Vec<WorldBlockEdit>), ContraptionError> {
        // Roles and blockstate facts are only known once a tier declares them;
        // classify the currently loaded tables before reading the verdicts.
        self.classify_loaded_blocks();
        let mut classes = BTreeMap::<u32, (bool, bool)>::new();
        let mut states = BTreeMap::new();
        for (pos, (state_id, block_id)) in world_blocks {
            states.insert(*pos, *state_id);
            let sticky = self.glue_blocks.contains(block_id);
            let immovable = self.behavior.is_immovable(block_id) || is_immovable_block_id(block_id);
            let class = classes.entry(*state_id).or_default();
            class.0 |= sticky;
            class.1 |= immovable;
        }
        let id = self.next_contraption_id;
        let next_id = id.checked_add(1).ok_or_else(|| {
            ContraptionError::CorruptSnapshot("contraption id space exhausted".to_string())
        })?;
        let (contraption, edits) = LiveContraption::assemble_with_glue(
            id,
            dim.raw() as i32,
            anchor,
            seed,
            &states,
            glue,
            |state| classes.get(&state).is_some_and(|class| class.0),
            |state| classes.get(&state).is_some_and(|class| class.1),
            kind,
            DEFAULT_MAX_CONTRAPTION_BLOCKS,
        )?;
        self.enable_create();
        self.next_contraption_id = next_id;
        self.offload
            .register_contraption(contraption, mob_zero_stress())
            .map_err(mob_offload_err)?;
        Ok((id, edits))
    }

    /// Mount an onboard actor (drill, harvester, deployer...) at a local cell
    /// of the live assembly `id`. Returns false when `id` is unknown.
#[cfg(test)]
    fn mount_contraption_actor(&mut self, id: u32, actor: ContraptionActor) -> bool {
        self.with_contraption(id, |contraption| contraption.actors.push(actor))
            .is_some()
    }

    /// Advance mounted Create actors and return their proposed world edits.
#[cfg(test)]
    fn step_contraption_actors(
        &mut self,
        id: u32,
        query: &dyn ContraptionWorldQuery,
    ) -> Option<ActorTickReport> {
        self.with_contraption(id, |contraption| contraption.step_actors(query))
    }

    /// Unmount a contraption only when every placement target is available.
    /// An unknown id returns an empty conflict list and preserves the bridge;
    /// a conflict puts the contraption back exactly where the scan found it.
#[cfg(test)]
    fn disassemble_contraption_checked<F>(
        &mut self,
        id: u32,
        is_occupied: F,
    ) -> Result<Vec<WorldBlockEdit>, Vec<ModBlockPos>>
    where
        F: Fn(ModBlockPos) -> bool,
    {
        let Some(contraption) = self.offload.unregister_contraption(id) else {
            return Err(Vec::new());
        };
        match contraption.disassemble_to_world_checked(is_occupied) {
            Ok(edits) => {
                self.assembly_stress.remove(&id);
                self.contraption_riders
                    .retain(|_, rider| rider.contraption != id);
                Ok(edits)
            }
            Err(conflicts) => {
                let stress = self
                    .assembly_stress
                    .get(&id)
                    .copied()
                    .unwrap_or_else(mob_zero_stress);
                let _ = self.offload.register_contraption(contraption, stress);
                Err(conflicts)
            }
        }
    }

    /// Attach player `eid` to a live contraption at world `anchor`. Each tick the
    /// rigid pose delta is granted to anti-cheat exactly.
#[cfg(test)]
    fn note_contraption_rider(&mut self, eid: i32, contraption: u32, anchor: [f64; 3]) -> bool {
        if self.offload.assembly(contraption).is_none() {
            return false;
        }
        self.contraption_riders
            .insert(eid, ContraptionRider { contraption, anchor });
        true
    }

    /// Attach player `eid` to a belt/conveyor carrying them `delta` per tick.
#[cfg(test)]
    fn note_belt_rider(&mut self, eid: i32, delta: [f64; 3]) {
        self.belt_riders.insert(eid, delta);
    }

    /// Declare a mod block tag's members, e.g. parsed from a loaded jar's
    /// `data/<ns>/tags/block/*.json`. `#` prefixes are normalized away.
#[cfg(test)]
    fn declare_tag(&mut self, tag: &str, members: impl IntoIterator<Item = impl Into<String>>) {
        let tag = tag.strip_prefix('#').unwrap_or(tag);
        let entry = self.tag_members.entry(ns_rl(tag)).or_default();
        for member in members {
            let name: String = member.into();
            entry.insert(ns_rl(&name));
        }
        // A freshly declared `#c:ores`/`#forge:chests`-family tag may name
        // already-loaded mod blocks — re-fold the hidden set right away.
        self.sync_antixray_tags();
    }

    /// Every loaded custom mod block id across every tier that declares one: the
    /// published JAR-first table, the Create registry, and the universal runtime.
    fn mod_block_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        if let Some(jar) = mob_jar_first_block_registry() {
            ids.extend(jar.blocks().iter().map(|b| b.id.clone()));
        }
        if let Some(reg) = self.create_registry() {
            ids.extend(reg.blocks().iter().map(|b| b.id.clone()));
        }
        if let Some(uni) = &self.universal {
            ids.extend(uni.registry().blocks().iter().map(|b| b.id.clone()));
        }
        ids
    }

    /// All expanded runtime state IDs of loaded mod block `name`.
    fn mod_state_ids_for_block(&self, name: &str) -> Vec<u32> {
        let mut out = Vec::new();
        if let Some(jar) = mob_jar_first_block_registry() {
            out.extend(
                jar.states()
                    .iter()
                    .filter(|e| e.block_id == name)
                    .map(|e| e.state_id),
            );
        }
        if let Some(reg) = self.create_registry() {
            out.extend(
                reg.states()
                    .iter()
                    .filter(|e| e.block_id == name)
                    .map(|e| e.state_id),
            );
        }
        if let Some(uni) = &self.universal {
            out.extend(
                uni.registry()
                    .states()
                    .iter()
                    .filter(|e| e.block_id == name)
                    .map(|e| e.state_id),
            );
        }
        out
    }

    /// Fold loaded mod ore/chest blocks into the anti-xray hidden set: members of
    /// the conventional `#c:ores` / `#forge:ores` / `#c:chests` / `#forge:chests`
    /// (and `*:barrels`) tag roots, plus loaded blocks whose names pattern-match
    /// (`*_ore`, `*chest*`, `*barrel*`, covering e.g. `create:zinc_ore` and
    /// `create:deepslate_zinc_ore` when a profile/addon declares them). Vanilla
    /// names resolve through `breg()`; custom mod state IDs are tracked in the
    /// bridge registry — both land in `hidden_extra()` for `is_hidden`.
    fn sync_antixray_tags(&mut self) -> usize {
        let mut names: BTreeSet<String> = BTreeSet::new();
        for (tag, members) in &self.tag_members {
            if mod_hidden_root_tag(tag) {
                names.extend(members.iter().cloned());
            }
        }
        for id in self.mod_block_ids() {
            let path = rl_path(&id);
            if path.ends_with("_ore") || path.contains("chest") || path.contains("barrel") {
                names.insert(id);
            }
        }
        if names.is_empty() {
            return 0;
        }
        let mut added = 0usize;
        {
            let mut extra = hidden_extra().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(reg) = breg() {
                for st in 0..reg.state_count() as u32 {
                    if names.contains(reg.name_of(st)) && extra.insert(st) {
                        added += 1;
                    }
                }
            }
            for name in &names {
                for st in self.mod_state_ids_for_block(name) {
                    self.mod_state_ids.insert(st);
                    if extra.insert(st) {
                        added += 1;
                    }
                }
            }
        }
        if added > 0 {
            HIDDEN_EXTRA_USED.store(true, Ordering::Relaxed);
        }
        added
    }

    /// Deterministic Configuration-phase packets: one `0x07` Registry Data frame
    /// covering every loaded mod block name (in the same create-then-universal
    /// canonical order the adapters' own wire test uses), then one
    /// `neoforge:frozen_registry*` sync sequence as `0x01` custom payloads —
    /// a single start payload naming the registry, its snapshot, and a single
    /// completion, exactly as NeoForge's `SyncRegistries.run` emits it.
    /// Empty while no mod offload profile is loaded — vanilla joins are
    /// bit-identical to a build without the feature.
#[cfg(test)]
    fn config_payloads(&self) -> Vec<(u8, Vec<u8>)> {
        if !self.mod_blocks_active() {
            return Vec::new();
        }
        let mut block_names = Vec::new();
        if let Some(reg) = self.create_registry() {
            block_names.extend(reg.blocks().iter().map(|b| b.id.clone()));
        }
        if let Some(uni) = &self.universal {
            block_names.extend(uni.registry().blocks().iter().map(|b| b.id.clone()));
        }
        let mut out = Vec::new();
        if let Ok(body) = mod_wire::build_config_registry_data_0x07("minecraft:block", &block_names)
        {
            out.push((mod_wire::CONFIG_REGISTRY_DATA_PACKET_ID, body));
        }
        let push_frames = |out: &mut Vec<(u8, Vec<u8>)>, frames: Vec<(String, Vec<u8>)>| {
            for (channel, payload) in frames {
                let mut body = Vec::with_capacity(1 + 32 + payload.len());
                body.push(CONFIG_CUSTOM_PAYLOAD_ID);
                mod_wire::write_mc_string(&mut body, &channel);
                body.extend_from_slice(&payload);
                out.push((CONFIG_CUSTOM_PAYLOAD_ID, body));
            }
        };
        // Both adapters share one `minecraft:block` registry, so the merged
        // entry list is snapshotted once: registry-entry id (the same index the
        // `0x07` frame above uses) -> block ResourceLocation.
        if !block_names.is_empty() {
            if let Ok(snapshot) =
                create_wire::frozen_registry_snapshot_from_entries("minecraft:block", &block_names)
            {
                if let Ok(frames) =
                    create_wire::build_neoforge_frozen_registry_sync_frames(&[snapshot])
                {
                    push_frames(&mut out, frames);
                }
            }
        }
        out
    }

    /// Advance the whole bridge by one server tick and return every output the
    /// engine produced: parallel factory region + contraption motion step, the
    /// coalesced kinetic UpdateTag deltas, the universal runtime step, actor
    /// world edits committed into the live world through the CAS path, and the
    /// exact carry grants into anti-cheat.
    fn step_tick(&mut self, tick: u64) -> BridgeTickOutput {
        self.step_tick_impl(tick, None, false)
    }

    /// Actor-query injection keeps the bridge integration test hermetic when
    /// the generated vanilla registry is absent from a clean-room checkout.
    /// Injected-query tests commit inline for backwards compatibility; the
    /// production tick uses the staged lock-free path.
#[cfg(test)]
    fn step_tick_with_actor_query(
        &mut self,
        tick: u64,
        actor_query: Option<&dyn ContraptionWorldQuery>,
    ) -> BridgeTickOutput {
        self.step_tick_impl(tick, actor_query, true)
    }

    fn step_tick_impl(
        &mut self,
        tick: u64,
        actor_query: Option<&dyn ContraptionWorldQuery>,
        commit_actors_inline: bool,
    ) -> BridgeTickOutput {
        self.ticks_stepped += 1;
        let mut out = BridgeTickOutput::default();

        // One deterministic engine step: factory regions and contraption
        // assemblies partitioned across `offload_workers`, folded in canonical
        // order — bit-identical for every worker count.
        let mut budget =
            OffloadBudget::new(MOD_OFFLOAD_MAX_WORK_UNITS).with_workers(self.offload_workers);
        budget.factory_region_steps = MOD_OFFLOAD_REGION_STEPS;
        budget.factory_region_micros = Some(MOD_OFFLOAD_REGION_US);
        match self.offload.step_tick(tick, budget) {
            Ok(report) => {
                out.factory_regions = report.factory_regions;
                out.factory_records = report.factory_records;
                out.work_units_used = report.work_units_used;
                out.assemblies_stepped = report.stepped;
                out.assemblies_deferred = report.deferred;
                out.assemblies_stopped =
                    report.overstressed + report.halted + report.over_budget;
                out.digest = report.digest;
            }
            Err(err) => {
                self.idle_ticks_skipped += 1;
                out.error = Some(format!("offload step refused: {err:?}"));
                return out;
            }
        }
        out.rail_events = self.offload.drain_rail_events();
        out.orbital_transfer_commits = self.offload.drain_orbital_transfer_commits();
        if let Some(universal) = &mut self.universal {
            out.universal_regions = universal
                .step_tick(tick, MOD_OFFLOAD_REGION_STEPS, Some(MOD_OFFLOAD_REGION_US))
                .len();
        }
        // Kernels the classification routed for arbitrary mod namespaces advance
        // inside the same per-tick allowance. A router with no runtime attached
        // returns immediately, so an unclassified bridge pays nothing.
        #[cfg(feature = "mod-suite")]
        {
            let stats = self
                .routing
                .router
                .tick_routed_kernels(tick, MobKernelRouting::tick_budget());
            self.routing.nodes_ticked = self
                .routing
                .nodes_ticked
                .saturating_add(stats.routed_nodes_ticked as u64);
        }
        // Kinetic deltas are real output, not noise: drain the coalesced
        // UpdateTag batch so RPM/stress changes reach the wire.
        if let Some(factory) = self.offload.factory_mut() {
            factory.drain_update_batch_into(&mut out.kinetic_updates);
        }
        self.kinetic_updates_emitted += out.kinetic_updates.len() as u64;

        // Actor pass: stage edits and inventory deltas while the bridge is
        // locked, but do not mutate the world here. Production (`commit_inline
        // == false`) leaves inventory uncommitted until `mod_offload_tick`
        // releases the process-wide bridge mutex, applies the world edits, and
        // reacquires the bridge to commit exactly the successful deltas.
        self.pending_actor_batches.clear();
        for id in self.offload.assembly_ids().collect::<Vec<_>>() {
            let Some((dim, batch)) = self.with_contraption(id, |contraption| {
                let dim = contraption.dim;
                let batch = match actor_query {
                    Some(query) => contraption.step_actors_staged(query),
                    None => contraption.step_actors_staged(&LiveModWorldQuery { dim }),
                };
                (dim, batch)
            }) else {
                continue;
            };
            let _ = dim;
            let world_edits: Vec<Option<WorldBlockEdit>> = batch
                .edits
                .iter()
                .map(|staged| mob_actor_world_edit(&staged.edit))
                .collect();
            if commit_actors_inline {
                let successes: Vec<bool> = world_edits
                    .iter()
                    .map(|edit| edit.as_ref().is_some_and(mob_commit_world_block_edit))
                    .collect();
                let commit = self.with_contraption(id, |contraption| {
                    contraption.commit_staged_actor_inventory(&batch, &successes)
                });
                if let Some(commit) = commit {
                    self.committed_actor_drops.extend(commit.drops);
                }
                self.world_block_edits_applied += successes.iter().filter(|&&ok| ok).count() as u64;
            } else {
                self.pending_actor_batches.push(PendingActorBatch {
                    contraption: id,
                    batch,
                });
                out.actor_edit_groups.push(world_edits.clone());
            }
            for edit in world_edits.iter().flatten() {
                out.world_block_edits.push(*edit);
            }
        }

        // Exact rigid-carry deltas: `passenger_delta` is the displacement the
        // contraption just applied to the rider's attached point; belts carry a
        // fixed per-tick velocity. Both go through `ac_note_carried_motion`, so
        // the move is granted exactly and NoFall treats the rider as supported —
        // no rubber-banding, no false fall damage, real teleports still flag.
        for (eid, rider) in self.contraption_riders.iter_mut() {
            let Some(contraption) = self.offload.assembly(rider.contraption) else {
                continue;
            };
            let Some(delta) = contraption.passenger_delta(rider.anchor) else {
                continue;
            };
            for (axis, d) in rider.anchor.iter_mut().zip(delta) {
                *axis += d;
            }
            ac_note_carried_motion(*eid, delta);
        }
        for (&eid, &delta) in &self.belt_riders {
            ac_note_carried_motion(eid, delta);
        }

        if !out.did_any_work() {
            self.idle_ticks_skipped += 1;
        }
        out
    }

    /// Commit staged actor inventory after world edits were applied outside
    /// the bridge mutex. `success_groups` uses the same batch/edit ordering as
    /// `actor_edit_groups` returned by the tick. Overflow drops are retained
    /// for `drain_committed_actor_drops` — never silently destroyed.
    fn finalize_staged_actor_batches(&mut self, success_groups: &[Vec<bool>]) -> Vec<WorldItemDrop> {
        let pending = std::mem::take(&mut self.pending_actor_batches);
        let mut drops = Vec::new();
        for (index, staged) in pending.into_iter().enumerate() {
            let empty = Vec::new();
            let successes = success_groups.get(index).unwrap_or(&empty);
            let report = self.with_contraption(staged.contraption, |contraption| {
                contraption.commit_staged_actor_inventory(&staged.batch, successes)
            });
            if let Some(report) = report {
                drops.extend(report.drops);
            }
        }
        self.committed_actor_drops.extend(drops.iter().cloned());
        drops
    }

    /// Drain item drops whose inventory effects have already committed.
    fn drain_committed_actor_drops(&mut self) -> Vec<WorldItemDrop> {
        std::mem::take(&mut self.committed_actor_drops)
    }

    /// Deterministic Save v2 binary snapshot: placed Create blocks as canonical
    /// blockstate strings (registry-reorder safe) plus live contraptions in
    /// create-adapter's name-based snapshot form.
    fn save_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(&MOD_OFFLOAD_SAVE_MAGIC);
        out.push(MOD_OFFLOAD_SAVE_VERSION);

        let placed: Vec<(&ModBlockPos, u32, &str)> = self
            .placed_create
            .iter()
            .filter_map(|(pos, state_id)| {
                self.create_registry()
                    .and_then(|reg| reg.encode_canonical(*state_id))
                    .filter(|canonical| !canonical.is_empty())
                    .map(|canonical| (pos, *state_id, canonical))
            })
            .collect();
        mod_wire::write_varint(&mut out, placed.len() as u32);
        for (pos, _, canonical) in placed {
            mob_w_i32(&mut out, pos.dim);
            mob_w_i32(&mut out, pos.x);
            mob_w_i32(&mut out, pos.y);
            mob_w_i32(&mut out, pos.z);
            mod_wire::write_mc_string(&mut out, canonical);
        }

        let snapshots: Vec<ContraptionSnapshot> = self
            .create_registry()
            .map(|reg| {
                self.offload
                    .assembly_ids()
                    .filter_map(|id| self.offload.assembly(id))
                    .map(|c| c.snapshot(reg))
                    .collect()
            })
            .unwrap_or_default();
        mod_wire::write_varint(&mut out, snapshots.len() as u32);
        for snap in &snapshots {
            mob_w_snapshot(&mut out, snap);
        }
        let rail = self.offload.rail_save_bytes();
        mod_wire::write_varint(&mut out, rail.len() as u32);
        out.extend_from_slice(&rail);
        out
    }

    /// Restore a `save_bytes` snapshot: replaces placed Create blocks and live
    /// contraptions. Canonical strings decode against the current registry, so
    /// reordered runtime IDs remap exactly like Save v2 promises.
    fn load_bytes(&mut self, bytes: &[u8]) -> Result<(), String> {
        let err = |m: &str| format!("mod-offload save: {m}");
        if bytes.len() < 5 || bytes[..4] != MOD_OFFLOAD_SAVE_MAGIC {
            return Err(err("bad magic"));
        }
        if bytes[4] != MOD_OFFLOAD_SAVE_VERSION && bytes[4] != 1 {
            return Err(err("unsupported version"));
        }
        let mut cursor = 5usize;

        // Decode into candidates first. In particular, do not arm or mutate
        // the live factory while parsing: a corrupt trailer must leave an
        // already-running bridge bit-for-bit untouched.
        let registry = core_create_registry(DEFAULT_BASE_STATE_ID);
        let placed_count = mod_wire::read_varint(bytes, &mut cursor)
            .ok_or_else(|| err("truncated placed count"))? as usize;
        if placed_count > MAX_BATCH_PLACED {
            return Err(err("placed count out of range"));
        }
        let mut pending = BTreeMap::new();
        for _ in 0..placed_count {
            let dim = mob_r_i32(bytes, &mut cursor).ok_or_else(|| err("truncated pos"))?;
            let x = mob_r_i32(bytes, &mut cursor).ok_or_else(|| err("truncated pos"))?;
            let y = mob_r_i32(bytes, &mut cursor).ok_or_else(|| err("truncated pos"))?;
            let z = mob_r_i32(bytes, &mut cursor).ok_or_else(|| err("truncated pos"))?;
            let canonical = mod_wire::read_mc_string(
                bytes,
                &mut cursor,
                mod_wire::MAX_REGISTRY_DATA_NAME_LEN,
            )
            .ok_or_else(|| err("truncated canonical state"))?;
            let state_id = registry
                .decode_canonical(&canonical)
                .ok_or_else(|| err("unknown canonical state"))?;
            if pending
                .insert(ModBlockPos::new(dim, x, y, z), state_id)
                .is_some()
            {
                return Err(err("duplicate placed block"));
            }
        }

        let contraption_count = mod_wire::read_varint(bytes, &mut cursor)
            .ok_or_else(|| err("truncated contraption count"))? as usize;
        if contraption_count > DEFAULT_MAX_CONTRAPTION_BLOCKS {
            return Err(err("contraption count out of range"));
        }
        let mut restored = Vec::with_capacity(contraption_count);
        for _ in 0..contraption_count {
            let snap = mob_r_snapshot(bytes, &mut cursor).ok_or_else(|| err("truncated snapshot"))?;
            restored.push(
                LiveContraption::restore(&snap, &registry)
                    .map_err(|e| err(&format!("corrupt contraption: {e:?}")))?,
            );
        }
        let mut rail_network = create_adapter::rail_network::RailNetwork::new();
        if bytes[4] == MOD_OFFLOAD_SAVE_VERSION {
            let rail_len = mod_wire::read_varint(bytes, &mut cursor)
                .ok_or_else(|| err("truncated rail snapshot len"))? as usize;
            let rail_bytes = bytes
                .get(cursor..cursor.saturating_add(rail_len))
                .ok_or_else(|| err("truncated rail snapshot"))?;
            cursor = cursor.saturating_add(rail_len);
            rail_network = create_adapter::rail_network::decode_snapshot(rail_bytes)
                .map_err(|e| err(&format!("corrupt rail snapshot: {e:?}")))?;
        }
        if cursor != bytes.len() {
            return Err(err("trailing bytes"));
        }

        // Validate the replacement factory as a fresh object. Replaying into
        // the live factory would leak every stale node when the new save has
        // fewer entries (and would mutate the bridge before validation ended).
        let mut candidate_factory = CreateFactory::new(registry);
        for (&pos, &state_id) in &pending {
            candidate_factory.place_block(pos, state_id);
        }
        if candidate_factory.kinetic_node_count() != pending.len() {
            return Err(err("placed blocks failed factory validation"));
        }
        OffloadBridge::validate_contraption_replacement(&restored, mob_zero_stress())
            .map_err(|e| err(&format!("contraption restore failed: {e:?}")))?;
        let mut max_id = 0u32;
        for contraption in &restored {
            max_id = max_id.max(contraption.id);
        }
        let next_contraption_id = max_id
            .checked_add(1)
            .ok_or_else(|| err("contraption id space exhausted"))?
            .max(1);

        // Every fallible validation is complete. Contraption replacement is
        // atomic inside the adapter; the factory and rail swaps below are
        // infallible ownership exchanges, so the whole load commits as one
        // replacement rather than a sequence of partial mutations.
        self.offload
            .replace_contraptions(restored, mob_zero_stress())
            .map_err(|e| err(&format!("contraption restore failed: {e:?}")))?;
        if Self::live_factory_owns_create_cells() {
            // The live mod-suite sidecar restores and executes Create cells
            // when both features are compiled. Validate the legacy offload
            // section above for corruption, then explicitly commit an empty
            // offload factory so no stale second owner survives migration.
            self.offload
                .replace_factory(CreateFactory::new(core_create_registry(DEFAULT_BASE_STATE_ID)));
            self.placed_create.clear();
        } else {
            self.offload.replace_factory(candidate_factory);
            self.placed_create = pending;
        }
        // The replacement factory starts with an empty gate table; re-learn
        // every gate the seam registered this session. `upsert_portal_gate`
        // re-solves the cells each aperture touches, so cross-gate kinetic
        // edges the restore could not see are repaired here.
        self.replay_portal_gates();
        self.assembly_stress.clear();
        self.next_contraption_id = self.next_contraption_id.max(next_contraption_id);
        self.offload.replace_rail_network(rail_network);
        Ok(())
    }
}

/// Sanity bound for a placed-block section; a real factory is nowhere near this.
const MAX_BATCH_PLACED: usize = 1 << 20;

/// `name` -> always-namespaced resource location (`"chest"` -> `"minecraft:chest"`).
fn ns_rl(name: &str) -> String {
    if name.contains(':') {
        name.to_string()
    } else {
        format!("minecraft:{name}")
    }
}

/// Live-world view handed to `LiveContraption::step_actors`: reads real chunk
/// cells through `block_at_dim` and resolves names, hardness and crop ages
/// from the vanilla registry. A cell the registry cannot name — an out-of-range
/// mod state, an absent registry — reports as air, a fail-closed skip rather
/// than a guess.
struct LiveModWorldQuery {
    dim: i32,
}

impl ContraptionWorldQuery for LiveModWorldQuery {
    fn cell_at(&self, pos: [i32; 3]) -> ActorCell {
        let Ok(raw) = u32::try_from(self.dim) else {
            return ActorCell::air();
        };
        let st = block_at_dim(DimId::from_raw(raw), pos[0], pos[1], pos[2]);
        let Some(reg) = breg() else {
            return ActorCell::air();
        };
        if (st as usize) >= reg.state_count() || reg.is_air(st) {
            return ActorCell::air();
        }
        let name = reg.name_of(st).to_string();
        let mut cell = ActorCell::block(
            name.clone(),
            !is_immovable_block_id(&name) && reg.hardness_of(st) >= 0.0,
        );
        cell.crop = mob_crop_cell(reg, st, &name);
        cell
    }

    fn place_state_for(&self, item_id: &str) -> Option<u32> {
        name_to_state(item_id)
    }
}

/// Maximum integer value declared for `prop` on `st`'s block in `reg`,
/// derived from the registry's own property domain rather than a hardcoded
/// per-crop age table.
fn mob_prop_max_u8(reg: &BReg, st: u32, prop: &str) -> Option<u8> {
    let mut max_val: Option<u8> = None;
    let mut consecutive_misses = 0u8;
    for value in 0u8..=32 {
        let text = value.to_string();
        let candidate = reg.with_prop(st, prop, &text);
        if reg.get_prop(candidate, prop).as_deref() == Some(text.as_str()) {
            max_val = Some(value);
            consecutive_misses = 0;
        } else if max_val.is_some() {
            consecutive_misses = consecutive_misses.saturating_add(1);
            if consecutive_misses >= 2 {
                break;
            }
        }
    }
    max_val
}

/// Select the primary crop drop `(item_id, count)` from evaluated block loot
/// rows: prefer the first non-seed item (falling back to the first positive
/// entry when all entries are seeds) and sum duplicate stacks of that item.
fn mob_select_crop_drop(items: &[crate::chest_loot::LootItem]) -> Option<(String, u32)> {
    let primary = items
        .iter()
        .find(|entry| entry.count > 0 && !entry.item.ends_with("_seeds"))
        .or_else(|| items.iter().find(|entry| entry.count > 0))?;
    let total = items
        .iter()
        .filter(|entry| entry.item == primary.item && entry.count > 0)
        .fold(0u32, |acc, entry| acc.saturating_add(entry.count as u32));
    Some((primary.item.clone(), total.max(1)))
}

/// Evaluate `name`'s block loot table at a specific `age` property value using
/// a deterministic seed so harvester probes stay reproducible.
fn mob_eval_crop_loot_at_age(name: &str, age: u8) -> Option<Vec<crate::chest_loot::LootItem>> {
    let mut block_properties = BTreeMap::new();
    block_properties.insert("age".to_string(), age.to_string());
    let ctx = crate::chest_loot::LootContext {
        block_id: Some(ns_rl(name)),
        block_properties,
        ..crate::chest_loot::LootContext::default()
    };
    let mut rng = crate::generation_math::Lcg::new(0);
    crate::chest_loot::evaluate_block_loot_table(name, &ctx, &mut rng)
}

/// Map a live crop state onto the harvester's `CropCell` from live registry
/// facts and mounted block loot tables: growth stage and `max_age` come from
/// the block's own `age` property domain, crop membership from `#minecraft:crops`/
/// `#c:crops`/`#forge:crops` or age-gated loot table output, and drop item/count
/// from the block's own mature loot table. Returns `None` for non-crops — the
/// harvester skips the cell entirely then.
fn mob_crop_cell(reg: &BReg, st: u32, name: &str) -> Option<CropCell> {
    let age: u8 = reg.get_prop(st, "age")?.parse().ok()?;
    let max_age = mob_prop_max_u8(reg, st, "age")?;
    if max_age == 0 {
        return None;
    }
    let is_tagged_crop = reg.in_tag(st, "minecraft:crops")
        || reg.in_tag(st, "c:crops")
        || reg.in_tag(st, "forge:crops");
    let (drop_item, drop_count) = match mob_eval_crop_loot_at_age(name, max_age) {
        Some(ripe_loot) => {
            let ripe_drop = mob_select_crop_drop(&ripe_loot)?;
            if !is_tagged_crop {
                // Non-tagged `age` blocks (e.g. nether wart, cocoa, or modded
                // crops) qualify only when their own loot table changes at
                // maturity, keeping fire/cactus/kelp/sugar_cane excluded.
                let young_drop = mob_eval_crop_loot_at_age(name, 0)
                    .and_then(|items| mob_select_crop_drop(&items));
                if young_drop.as_ref() == Some(&ripe_drop) {
                    return None;
                }
            }
            ripe_drop
        }
        None => {
            if !is_tagged_crop || name_to_item(name).is_none() {
                return None;
            }
            (ns_rl(name), 1)
        }
    };
    Some(CropCell {
        age,
        max_age,
        drop_item,
        drop_count,
    })
}

/// Translate one reported `ActorWorldEdit` into the world-space `WorldBlockEdit`
/// the commit queue applies. `ResetCrop` re-resolves the live crop to its age-0
/// state; an edit that cannot resolve a target state is dropped, never guessed.
fn mob_actor_world_edit(edit: &ActorWorldEdit) -> Option<WorldBlockEdit> {
    match edit {
        ActorWorldEdit::BreakBlock { pos } => Some(WorldBlockEdit {
            pos: *pos,
            state_id: None,
        }),
        ActorWorldEdit::PlaceBlock { pos, state_id, .. } => Some(WorldBlockEdit {
            pos: *pos,
            state_id: Some(*state_id),
        }),
        ActorWorldEdit::ResetCrop { pos } => {
            let raw = u32::try_from(pos.dim).ok()?;
            let st = block_at_dim(DimId::from_raw(raw), pos.x, pos.y, pos.z);
            let reset = breg().map(|reg| reg.with_prop(st, "age", "0"))?;
            (reset != st).then_some(WorldBlockEdit {
                pos: *pos,
                state_id: Some(reset),
            })
        }
    }
}

/// Commit one bridge-produced world edit through the same CAS write path the
/// server uses, preserving dimension awareness and every side effect (lighting,
/// anti-xray, block entities, redstone, persistence notes). Fails closed on
/// out-of-bounds cells, immovable targets, and cells another writer already
/// raced past; returns whether the edit landed.
fn mob_commit_world_block_edit(edit: &WorldBlockEdit) -> bool {
    let Ok(raw) = u32::try_from(edit.pos.dim) else {
        return false;
    };
    let dim = DimId::from_raw(raw);
    let (x, y, z) = (edit.pos.x, edit.pos.y, edit.pos.z);
    if !(MIN_Y..MIN_Y + 384).contains(&y) {
        return false;
    }
    let target = edit.state_id.unwrap_or(0);
    let old = block_at_dim(dim, x, y, z);
    if old == target {
        return false;
    }
    if let Some(reg) = breg() {
        if (old as usize) < reg.state_count() && is_immovable_block_id(reg.name_of(old)) {
            return false;
        }
    }
    set_block_if_dim(dim, x, y, z, target, Some(old))
}

/// Path component of a resource location (`"create:zinc_ore"` -> `"zinc_ore"`).
fn rl_path(id: &str) -> &str {
    id.split_once(':').map(|(_, p)| p).unwrap_or(id)
}

/// Conventional tags whose members anti-xray should hide (mirrors the predicate
/// `register_hidden_tags_from_dir` uses for datapack tags).
fn mod_hidden_root_tag(tag: &str) -> bool {
    matches!(
        tag,
        "c:ores" | "forge:ores" | "c:chests" | "forge:chests" | "c:barrels" | "forge:barrels"
    ) || tag.starts_with("c:ores/")
        || tag.starts_with("forge:ores/")
        || tag.ends_with(":ores")
}

// ---------- deterministic binary codec (create-adapter wire style) ----------

fn mob_w_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn mob_w_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn mob_w_f64(out: &mut Vec<u8>, v: f64) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn mob_r_i32(bytes: &[u8], cursor: &mut usize) -> Option<i32> {
    let s = bytes.get(*cursor..*cursor + 4)?;
    *cursor += 4;
    Some(i32::from_be_bytes(s.try_into().ok()?))
}

fn mob_r_f32(bytes: &[u8], cursor: &mut usize) -> Option<f32> {
    let s = bytes.get(*cursor..*cursor + 4)?;
    *cursor += 4;
    Some(f32::from_be_bytes(s.try_into().ok()?))
}

fn mob_r_f64(bytes: &[u8], cursor: &mut usize) -> Option<f64> {
    let s = bytes.get(*cursor..*cursor + 8)?;
    *cursor += 8;
    Some(f64::from_be_bytes(s.try_into().ok()?))
}

fn mob_w_snapshot(out: &mut Vec<u8>, snap: &ContraptionSnapshot) {
    out.extend_from_slice(&snap.id.to_be_bytes());
    mob_w_i32(out, snap.dim);
    for v in snap.anchor {
        mob_w_i32(out, v);
    }
    match snap.kind {
        ContraptionKind::Bearing {
            angular_deg_per_tick,
        } => {
            out.push(0);
            mob_w_f32(out, angular_deg_per_tick);
        }
        ContraptionKind::Linear { velocity_per_tick } => {
            out.push(1);
            for v in velocity_per_tick {
                mob_w_f64(out, v);
            }
        }
        ContraptionKind::BoundedLinear {
            velocity_per_tick,
            min_offset,
            max_offset,
            reverse_at_bounds,
        } => {
            out.push(2);
            for v in velocity_per_tick {
                mob_w_f64(out, v);
            }
            for v in min_offset {
                mob_w_f64(out, v);
            }
            for v in max_offset {
                mob_w_f64(out, v);
            }
            out.push(u8::from(reverse_at_bounds));
        }
        ContraptionKind::Minecart {
            speed_per_tick,
            heading_yaw,
        } => {
            out.push(3);
            mob_w_f64(out, speed_per_tick);
            mob_w_f64(out, heading_yaw);
        }
    }
    mob_w_f32(out, snap.yaw_deg);
    mob_w_f32(out, snap.pitch_deg);
    for v in snap.translation {
        mob_w_f64(out, v);
    }
    mod_wire::write_varint(out, snap.cells.len() as u32);
    for (local, name) in &snap.cells {
        for v in *local {
            mob_w_i32(out, v);
        }
        mod_wire::write_mc_string(out, name);
    }
    mod_wire::write_varint(out, snap.storage.capacity_slots() as u32);
    mod_wire::write_varint(out, snap.storage.used_slots() as u32);
    for (item_id, count) in snap.storage.slots() {
        mod_wire::write_mc_string(out, item_id);
        out.extend_from_slice(&count.to_be_bytes());
    }
    mod_wire::write_varint(out, snap.actors.len() as u32);
    for actor in &snap.actors {
        for v in actor.local {
            mob_w_i32(out, v);
        }
        for v in actor.facing {
            mob_w_i32(out, v);
        }
        match &actor.kind {
            ContraptionActorKind::MechanicalDrill => out.push(0),
            ContraptionActorKind::MechanicalSaw => out.push(1),
            ContraptionActorKind::MechanicalHarvester => out.push(2),
            ContraptionActorKind::MechanicalPlough => out.push(3),
            ContraptionActorKind::MechanicalDeployer { filter_item: None } => out.push(4),
            ContraptionActorKind::MechanicalDeployer {
                filter_item: Some(item),
            } => {
                out.push(5);
                mod_wire::write_mc_string(out, item);
            }
            ContraptionActorKind::PortableStorageInterface => out.push(6),
        }
    }
}

fn mob_r_snapshot(bytes: &[u8], cursor: &mut usize) -> Option<ContraptionSnapshot> {
    let id = u32::from_be_bytes(bytes.get(*cursor..*cursor + 4)?.try_into().ok()?);
    *cursor += 4;
    let dim = mob_r_i32(bytes, cursor)?;
    let mut anchor = [0; 3];
    for v in &mut anchor {
        *v = mob_r_i32(bytes, cursor)?;
    }
    let kind = match *bytes.get(*cursor)? {
        0 => {
            *cursor += 1;
            ContraptionKind::Bearing {
                angular_deg_per_tick: mob_r_f32(bytes, cursor)?,
            }
        }
        1 => {
            *cursor += 1;
            let mut velocity_per_tick = [0.0; 3];
            for v in &mut velocity_per_tick {
                *v = mob_r_f64(bytes, cursor)?;
            }
            ContraptionKind::Linear { velocity_per_tick }
        }
        2 => {
            *cursor += 1;
            let mut velocity_per_tick = [0.0; 3];
            for v in &mut velocity_per_tick {
                *v = mob_r_f64(bytes, cursor)?;
            }
            let mut min_offset = [0.0; 3];
            for v in &mut min_offset {
                *v = mob_r_f64(bytes, cursor)?;
            }
            let mut max_offset = [0.0; 3];
            for v in &mut max_offset {
                *v = mob_r_f64(bytes, cursor)?;
            }
            let rev_byte = *bytes.get(*cursor)?;
            *cursor += 1;
            let reverse_at_bounds = match rev_byte {
                0 => false,
                1 => true,
                _ => return None,
            };
            ContraptionKind::BoundedLinear {
                velocity_per_tick,
                min_offset,
                max_offset,
                reverse_at_bounds,
            }
        }
        3 => {
            *cursor += 1;
            let speed_per_tick = mob_r_f64(bytes, cursor)?;
            let heading_yaw = mob_r_f64(bytes, cursor)?;
            ContraptionKind::Minecart {
                speed_per_tick,
                heading_yaw,
            }
        }
        _ => return None,
    };
    kind.validate().ok()?;
    let yaw_deg = mob_r_f32(bytes, cursor)?;
    let pitch_deg = mob_r_f32(bytes, cursor)?;
    let mut translation = [0.0; 3];
    for v in &mut translation {
        *v = mob_r_f64(bytes, cursor)?;
    }
    let cell_count = mod_wire::read_varint(bytes, cursor)? as usize;
    if cell_count > DEFAULT_MAX_CONTRAPTION_BLOCKS {
        return None;
    }
    let mut cells = Vec::with_capacity(cell_count);
    for _ in 0..cell_count {
        let mut local = [0; 3];
        for v in &mut local {
            *v = mob_r_i32(bytes, cursor)?;
        }
        let name = mod_wire::read_mc_string(bytes, cursor, mod_wire::MAX_REGISTRY_DATA_NAME_LEN)?;
        cells.push((local, name));
    }
    let capacity_slots = mod_wire::read_varint(bytes, cursor)? as usize;
    if capacity_slots > DEFAULT_MAX_CONTRAPTION_BLOCKS {
        return None;
    }
    let used_slots = mod_wire::read_varint(bytes, cursor)? as usize;
    if used_slots > capacity_slots {
        return None;
    }
    let mut storage = ContraptionStorage::new(capacity_slots);
    for _ in 0..used_slots {
        let item_id =
            mod_wire::read_mc_string(bytes, cursor, mod_wire::MAX_REGISTRY_DATA_NAME_LEN)?;
        let count_bytes = bytes.get(*cursor..*cursor + 8)?;
        *cursor += 8;
        let mut remaining = u64::from_be_bytes(count_bytes.try_into().ok()?);
        if remaining == 0 {
            return None;
        }
        while remaining > 0 {
            let chunk = remaining.min(u64::from(u32::MAX)) as u32;
            if storage.insert_item(&item_id, chunk) != 0 {
                return None;
            }
            remaining -= u64::from(chunk);
        }
    }
    let actor_count = mod_wire::read_varint(bytes, cursor)? as usize;
    if actor_count > DEFAULT_MAX_CONTRAPTION_BLOCKS {
        return None;
    }
    let mut actors = Vec::with_capacity(actor_count);
    for _ in 0..actor_count {
        let mut local = [0; 3];
        for v in &mut local {
            *v = mob_r_i32(bytes, cursor)?;
        }
        let mut facing = [0; 3];
        for v in &mut facing {
            *v = mob_r_i32(bytes, cursor)?;
        }
        let tag = *bytes.get(*cursor)?;
        *cursor += 1;
        let actor_kind = match tag {
            0 => ContraptionActorKind::MechanicalDrill,
            1 => ContraptionActorKind::MechanicalSaw,
            2 => ContraptionActorKind::MechanicalHarvester,
            3 => ContraptionActorKind::MechanicalPlough,
            4 => ContraptionActorKind::MechanicalDeployer { filter_item: None },
            5 => {
                let item =
                    mod_wire::read_mc_string(bytes, cursor, mod_wire::MAX_REGISTRY_DATA_NAME_LEN)?;
                ContraptionActorKind::MechanicalDeployer {
                    filter_item: Some(item),
                }
            }
            6 => ContraptionActorKind::PortableStorageInterface,
            _ => return None,
        };
        actors.push(ContraptionActor {
            local,
            facing,
            kind: actor_kind,
        });
    }
    Some(ContraptionSnapshot {
        id,
        dim,
        anchor,
        kind,
        yaw_deg,
        pitch_deg,
        translation,
        cells,
        storage,
        actors,
    })
}

// ---------- global bridge + tick hook ----------

/// Fast-path atomic guard so untouched vanilla servers skip acquiring the
/// process-wide offload mutex every tick. Initialized `true` so the first tick
/// checks `MEGU_MOD_OFFLOAD` once and parks to `false` when idle; any call to
/// `mod_offload_bridge()` flips it back to `true`.
static MOD_OFFLOAD_ACTIVE: AtomicBool = AtomicBool::new(true);

fn mod_offload_bridge_raw() -> &'static Mutex<ModOffloadBridge> {
    static BRIDGE: OnceLock<Mutex<ModOffloadBridge>> = OnceLock::new();
    BRIDGE.get_or_init(|| Mutex::new(ModOffloadBridge::from_env()))
}

/// The process-wide bridge, lazily armed from `MEGU_MOD_OFFLOAD`.
fn mod_offload_bridge() -> &'static Mutex<ModOffloadBridge> {
    MOD_OFFLOAD_ACTIVE.store(true, Ordering::Release);
    mod_offload_bridge_raw()
}

/// Spawn committed contraption actor overflow drops into the live item-drop
/// pool. Called only after the process-wide bridge mutex has been released so
/// bridge and drop-pool locks are never nested. Returns the number of spawned
/// item entities.
fn mob_spawn_committed_actor_drops(committed: &[WorldItemDrop]) -> usize {
    if committed.is_empty() {
        return 0;
    }
    let empty_comps: Comps = Vec::new();
    let mut spawned = 0usize;
    for drop in committed {
        if drop.count == 0 {
            continue;
        }
        let Ok(raw_dim) = u32::try_from(drop.pos.dim) else {
            continue;
        };
        let dim = DimId::from_raw(raw_dim);
        let Some(item) = name_to_item(&drop.item_id) else {
            eprintln!(
                "[mod-offload] skipping unmapped actor overflow drop {:?}",
                drop.item_id
            );
            continue;
        };
        let stack_max = item_stack_max(item, &empty_comps).clamp(1, i64::from(u8::MAX)) as u32;
        let mut remaining = drop.count;
        while remaining > 0 {
            let cnt = remaining.min(stack_max) as u8;
            remaining -= u32::from(cnt);
            let entity = Drop {
                eid: NEXT_EID.fetch_add(1, Ordering::SeqCst),
                x: drop.pos.x as f64 + 0.5,
                y: drop.pos.y as f64 + 0.25,
                z: drop.pos.z as f64 + 0.5,
                item,
                cnt,
                comps: Vec::new(),
                age: 0,
                target: None,
                thrower: None,
            }
            .world_scatter(dim);
            spawn_drop_in_dim(entity, dim);
            spawned = spawned.saturating_add(1);
        }
    }
    spawned
}

/// Per-tick entry wired from `game_tick` as `run("mod_offload", mod_offload_tick)`.
fn mod_offload_tick() {
    if !MOD_OFFLOAD_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let tick = TICK_IDX.load(Ordering::Relaxed);
    let (edit_groups, had_work, pre_committed_drops) = {
        let Ok(mut bridge) = mod_offload_bridge_raw().lock() else {
            return;
        };
        if !bridge.has_work() && bridge.committed_actor_drops.is_empty() {
            MOD_OFFLOAD_ACTIVE.store(false, Ordering::Release);
            return;
        }
        if !bridge.has_work() {
            let pending_drops = bridge.drain_committed_actor_drops();
            (Vec::new(), !pending_drops.is_empty(), pending_drops)
        } else {
            let out = bridge.step_tick(tick);
            let had_work = out.did_any_work();
            if out.actor_edit_groups.is_empty() {
                // Common case: no staged world writes — avoid a second mutex lock.
                let pending_drops = if bridge.committed_actor_drops.is_empty() {
                    Vec::new()
                } else {
                    bridge.drain_committed_actor_drops()
                };
                if !had_work && pending_drops.is_empty() {
                    bridge.idle_ticks_skipped = bridge.idle_ticks_skipped.saturating_add(1);
                }
                (Vec::new(), had_work, pending_drops)
            } else {
                (out.actor_edit_groups, had_work, Vec::new())
            }
        }
    };
    if !pre_committed_drops.is_empty() {
        mob_spawn_committed_actor_drops(&pre_committed_drops);
    }
    if edit_groups.is_empty() {
        return;
    }
    // The process-wide offload bridge mutex is released here, before any live
    // world write. World application must never call back into a held bridge.
    let mut success_groups = Vec::with_capacity(edit_groups.len());
    for group in &edit_groups {
        success_groups.push(
            group
                .iter()
                .map(|edit| edit.as_ref().is_some_and(mob_commit_world_block_edit))
                .collect::<Vec<bool>>(),
        );
    }
    let committed_drops = if let Ok(mut bridge) = mod_offload_bridge_raw().lock() {
        let applied: u64 = success_groups
            .iter()
            .flat_map(|group| group.iter())
            .filter(|&&ok| ok)
            .count() as u64;
        bridge.world_block_edits_applied =
            bridge.world_block_edits_applied.saturating_add(applied);
        bridge.finalize_staged_actor_batches(&success_groups);
        let drained = bridge.drain_committed_actor_drops();
        if !had_work && applied == 0 && drained.is_empty() {
            bridge.idle_ticks_skipped = bridge.idle_ticks_skipped.saturating_add(1);
        }
        drained
    } else {
        Vec::new()
    };
    if !committed_drops.is_empty() {
        mob_spawn_committed_actor_drops(&committed_drops);
    }
}

/// Configuration-phase packets a joining NeoForge client needs for the custom
/// block space; empty on a vanilla server.
#[cfg(test)]
fn mod_offload_config_payloads() -> Vec<(u8, Vec<u8>)> {
    mod_offload_bridge()
        .lock()
        .map(|b| b.config_payloads())
        .unwrap_or_default()
}

/// Whether the bridge holds state Save v2 must persist — the `MOF1` trailer is
/// emitted only then, keeping untouched vanilla saves byte-identical. Uses
/// `mod_offload_bridge_raw()` so world saves never re-arm `MOD_OFFLOAD_ACTIVE`
/// when no offload state exists.
fn mod_offload_has_state() -> bool {
    mod_offload_bridge_raw()
        .lock()
        .map(|b| b.has_persistent_state())
        .unwrap_or(false)
}

/// Save v2 bytes for the whole offload state (placed blocks + contraptions).
fn mod_offload_save_bytes() -> Vec<u8> {
    mod_offload_bridge_raw()
        .lock()
        .map(|b| b.save_bytes())
        .unwrap_or_default()
}

/// Restore `mod_offload_save_bytes`; `false` on lock failure or a corrupt buffer
/// (the existing state is left untouched either way).
fn mod_offload_load_bytes(bytes: &[u8]) -> bool {
    mod_offload_bridge()
        .lock()
        .map(|mut b| b.load_bytes(bytes).is_ok())
        .unwrap_or(false)
}

// ---------- portal gate forwarding (feature `mod-suite`) ----------

/// Put the Aeronautics gate table back to `prior` after a factory-side
/// refusal: re-upsert the displaced gate, or drop the one this call added.
#[cfg(feature = "mod-suite")]
fn mod_offload_rollback_portal_gate(gate_id: u64, prior: Option<ModOffloadPortalGateLink>) {
    match prior {
        Some(link) => {
            let _ = aeronautics_bridge_upsert_portal_gate(link);
        }
        None => {
            let _ = aeronautics_bridge_remove_portal_gate(gate_id);
        }
    }
}

/// Register (or replace) one portal gate on every live consumer: the
/// Aeronautics fleet's crossing table and the offload `CreateFactory`'s
/// kinetic coupling.
///
/// The link is validated before either table is touched; the Aeronautics
/// upsert is atomic (its `PortalLinkTable` validates and capacity-checks
/// before inserting); the factory runs last because a gate change re-solves
/// whole kinetic components. A factory refusal — or a poisoned bridge lock —
/// rolls the Aeronautics side back to exactly what it held before (including
/// "nothing"), so a rejected link never leaves the two tables disagreeing.
/// The gate is also recorded on the bridge itself: a factory (re)built later
/// by `enable_create` or a save restore re-learns every live aperture from
/// that record instead of silently starting with an empty table.
#[cfg(feature = "mod-suite")]
pub fn mod_offload_upsert_portal_gate(
    link: ModOffloadPortalGateLink,
) -> Result<Vec<KineticUpdateTag>, String> {
    link.validate()
        .map_err(|error| format!("portal gate {} rejected: {error}", link.gate_id))?;
    // Snapshot what Aeronautics holds for this id before the upsert, so a
    // factory refusal restores it verbatim — re-upserting a displaced gate
    // must not delete the gate it replaced.
    let aero_prior = aeronautics_bridge_raw()
        .lock()
        .ok()
        .and_then(|bridge| bridge.portal_links().gate(link.gate_id).copied());
    aeronautics_bridge_upsert_portal_gate(link)?;
    let mut bridge = match mod_offload_bridge_raw().lock() {
        Ok(guard) => guard,
        Err(_) => {
            mod_offload_rollback_portal_gate(link.gate_id, aero_prior);
            return Err("mod-offload bridge lock poisoned".to_string());
        }
    };
    let factory_result = match bridge.offload.factory_mut() {
        Some(factory) => factory.upsert_portal_gate(link).map_err(|error| {
            format!(
                "create factory refused portal gate {}: {error}",
                link.gate_id
            )
        }),
        // No live factory means no kinetic coupling to update; the gate stays
        // recorded on the bridge for the factory `enable_create` builds later.
        None => Ok(Vec::new()),
    };
    match factory_result {
        Ok(tags) => {
            bridge.portal_gates.insert(link.gate_id, link);
            Ok(tags)
        }
        Err(error) => {
            drop(bridge);
            mod_offload_rollback_portal_gate(link.gate_id, aero_prior);
            Err(error)
        }
    }
}

/// Drop one portal gate from every live consumer: the Aeronautics crossing
/// table, the offload factory's kinetic coupling, and the bridge's own record
/// (so a later factory rebuild cannot resurrect it).
///
/// Returns `(live, diffs)`: `live` reports the gate was registered on at
/// least one consumer, and `diffs` is the factory's `KineticUpdateTag` delta —
/// also queued in its update batch, so the next tick re-emits it on the wire.
#[cfg(feature = "mod-suite")]
pub fn mod_offload_remove_portal_gate(gate_id: u64) -> (bool, Vec<KineticUpdateTag>) {
    let aero_removed = aeronautics_bridge_remove_portal_gate(gate_id);
    let mut live = aero_removed;
    let mut diffs = Vec::new();
    if let Ok(mut bridge) = mod_offload_bridge_raw().lock() {
        live |= bridge.portal_gates.remove(&gate_id).is_some();
        if let Some(factory) = bridge.offload.factory_mut() {
            diffs = factory.remove_portal_gate(gate_id);
        }
    }
    (live, diffs)
}

#[cfg(all(test, feature = "create-offload"))]
mod mod_offload_bridge_tests {
    use super::*;
    use create_adapter::contraption_adapter::{ActorCell, ActorWorldEdit, SuperGlueBox};

    fn fresh_bridge() {
        *mod_offload_bridge().lock().unwrap_or_else(|e| e.into_inner()) = ModOffloadBridge::new();
    }

    /// Pin this process to "the offload bridge owns Create cells" for the
    /// duration of one test.
    ///
    /// [`ModOffloadBridge::live_factory_owns_create_cells`] reads the
    /// process-global `block_registry::live_create_enabled` flag, and while it
    /// is set, `place_create_block` refuses every world cell (one position, one
    /// kinetic owner) instead of mirroring it into the bridge's factory. That
    /// flag lives for the whole test binary, so a sibling test that arms the
    /// Create adapter would silently turn every placement here into a no-op —
    /// the assertions would then measure test ordering, not bridge behaviour.
    /// `block_registry::LIVE_CREATE_TEST_GATE` is the sanctioned override
    /// (2 = force off); the previous value is restored on drop so this module
    /// never decides process-wide ownership for anyone else.
    #[cfg(feature = "mod-suite")]
    struct MobCreateCellsOwnedByBridge(u8);

    #[cfg(feature = "mod-suite")]
    impl MobCreateCellsOwnedByBridge {
        fn pinned() -> Self {
            Self(crate::block_registry::LIVE_CREATE_TEST_GATE.swap(
                2,
                std::sync::atomic::Ordering::Relaxed,
            ))
        }
    }

    #[cfg(feature = "mod-suite")]
    impl std::ops::Drop for MobCreateCellsOwnedByBridge {
        fn drop(&mut self) {
            crate::block_registry::LIVE_CREATE_TEST_GATE
                .store(self.0, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Without `mod-suite` there is no live Create runtime that could own world
    /// cells: `live_factory_owns_create_cells` is a constant `false`, so the
    /// pin has nothing to override.
    #[cfg(not(feature = "mod-suite"))]
    struct MobCreateCellsOwnedByBridge;

    #[cfg(not(feature = "mod-suite"))]
    impl MobCreateCellsOwnedByBridge {
        fn pinned() -> Self {
            Self
        }
    }

    #[test]
    fn mod_offload_bridge_glue_actors_and_checked_disassembly() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        struct StoneAt([i32; 3]);
        impl ContraptionWorldQuery for StoneAt {
            fn cell_at(&self, pos: [i32; 3]) -> ActorCell {
                if pos == self.0 {
                    ActorCell::block("minecraft:stone", true)
                } else {
                    ActorCell::air()
                }
            }
        }

        let mut bridge = ModOffloadBridge::new();
        let dim = DimId::from_raw(6);
        let seed = [10, 64, 10];
        let attached = [11, 64, 10];
        let unglued = [12, 64, 10];
        let mut world = BTreeMap::from([
            (seed, (100, "minecraft:stone".to_string())),
            (attached, (101, "minecraft:oak_planks".to_string())),
            (unglued, (102, "minecraft:stone".to_string())),
        ]);
        let glue = SuperGlueVolume::from_boxes(vec![SuperGlueBox::new(seed, attached)]);
        let driver = ContraptionKind::Linear {
            velocity_per_tick: [0.0; 3],
        };

        world.insert(attached, (101, "minecraft:bedrock".to_string()));
        assert_eq!(
            bridge.assemble_contraption_with_glue(dim, seed, seed, &world, &glue, driver),
            Err(ContraptionError::ImmovableBlock { pos: attached })
        );
        assert_eq!(bridge.next_contraption_id, 1);
        assert_eq!(bridge.offload.assembly_count(), 0);
        world.insert(attached, (101, "minecraft:oak_planks".to_string()));

        let (id, removals) = bridge
            .assemble_contraption_with_glue(dim, seed, seed, &world, &glue, driver)
            .unwrap();
        assert_eq!(id, 1);
        assert_eq!(removals.len(), 2);
        assert!(removals.iter().all(|edit| edit.state_id.is_none()));
        assert!(!removals.iter().any(|edit| edit.pos.x == unglued[0]));

        assert!(bridge.mount_contraption_actor(
            id,
            ContraptionActor {
                local: [1, 0, 0],
                facing: [1, 0, 0],
                kind: ContraptionActorKind::MechanicalDrill,
            },
        ));
        let report = bridge.step_contraption_actors(id, &StoneAt(unglued)).unwrap();
        assert_eq!(report.edits, vec![ActorWorldEdit::BreakBlock {
            pos: ModBlockPos::new(dim.raw() as i32, unglued[0], unglued[1], unglued[2])
        }]);
        assert!(bridge.step_contraption_actors(id + 1, &StoneAt(unglued)).is_none());

        assert!(bridge.note_contraption_rider(900, id, [10.0, 64.0, 10.0]));
        let conflict = ModBlockPos::new(dim.raw() as i32, attached[0], attached[1], attached[2]);
        assert_eq!(
            bridge.disassemble_contraption_checked(id, |pos| pos == conflict),
            Err(vec![conflict])
        );
        assert!(bridge.offload.assembly(id).is_some());
        assert!(bridge.contraption_riders.contains_key(&900));

        let edits = bridge.disassemble_contraption_checked(id, |_| false).unwrap();
        assert_eq!(edits.len(), 2);
        assert_eq!(
            edits.iter().filter_map(|edit| edit.state_id).collect::<Vec<_>>(),
            vec![100, 101]
        );
        assert!(bridge.offload.assembly(id).is_none());
        assert!(!bridge.contraption_riders.contains_key(&900));
        assert_eq!(bridge.disassemble_contraption_checked(id, |_| false), Err(Vec::new()));
    }

    /// Synthetic `Client` (same fixture style as `entity_fluid`'s tests) — a
    /// loopback socket, survival game mode, and an unregistered dimension slot so
    /// `block_at_dim`/`ac_server_supported` read cheap all-air terrain.
    fn mk_client(name: &str, eid: i32, dim: DimId, pos: (f64, f64, f64)) -> Arc<Client> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stream = TcpStream::connect(addr).unwrap();
        let _accepted = listener.accept().unwrap();
        Arc::new(Client {
            eid,
            uuid: [7u8; 16],
            name: name.to_string(),
            pos: Mutex::new((pos.0, pos.1, pos.2, 0.0, 0.0, true)),
            teleport: Mutex::new(Default::default()),
            hp: Mutex::new(20.0),
            sock: Mutex::new(stream),
            inv: Mutex::new(HashMap::new()),
            cursor: Mutex::new((0, 0, Vec::new())),
            drag: Mutex::new((-1, Vec::new())),
            open_chest: Mutex::new(None),
            chest_sync: Mutex::new(None),
            open_furnace: Mutex::new(None),
            craft: Mutex::new(HashMap::new()),
            craft9: Mutex::new(HashMap::new()),
            open_table: Mutex::new(false),
            bow_draw: Mutex::new(None),
            dig: Mutex::new(None),
            eat_start: Mutex::new(None),
            blocking: Mutex::new(false),
            sprinting: Mutex::new(false),
            sneaking: Mutex::new(false),
            last_melee: Mutex::new(Instant::now() - Duration::from_secs(10)),
            fall_fly: Mutex::new(false),
            invulnerable: Mutex::new(0),
            spawn_invulnerable: AtomicI32::new(0),
            last_hurt: Mutex::new(0.0),
            shield_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
            absorb: Mutex::new(0.0),
            lod_v1_enabled: AtomicBool::new(false),
            underground_revealed: AtomicBool::new(false),
            sleeping: Mutex::new(None),
            inv_state_id: AtomicI32::new(0),
            generic_kill_pending: AtomicBool::new(false),
            use_on_resend: Mutex::new(None),
            chunk_warm: Mutex::new(HashMap::new()),
            pearl_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
            xp: Mutex::new(0),
            skin: Mutex::new(None),
            seen: Mutex::new(EntityIntSet::default()),
            chunks: Mutex::new(HashSet::new()),
            chunk_ack: Mutex::new(ChunkFeedback::new(1)),
            gen_sources: Mutex::new(GenSources::default()),
            gm: Mutex::new(0),
            fall_from: Mutex::new(pos.1),
            food: Mutex::new(20),
            air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
            armor_pts: Mutex::new(0),
            sat: Mutex::new(5.0),
            walk_acc: Mutex::new(0.0),
            lastp: Mutex::new(pos),
            spawn_pt: Mutex::new(None),
            dim: Mutex::new(dim),
            spawn_dim: Mutex::new(dim),
            view: Mutex::new(2),
            in_portal: Mutex::new(false),
            portal_at: Mutex::new(None),
            held: Mutex::new(0),
            effs: Mutex::new(Vec::new()),
        })
    }

    /// Vanilla sprint-jump allowance is ~0.564 blocks/tick; every carry below
    /// exceeds it, so a missing grant would flag on the first move.
    #[test]
    fn mod_offload_belt_and_contraption_carry_prevents_ac_rubberband() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        fresh_bridge();
        let dim = DimId::from_raw(9);
        let belt_eid = 977_001;
        let lift_eid = 977_002;
        let hack_eid = 977_003;
        let belt = mk_client("mob_belt_rider", belt_eid, dim, (0.5, 80.0, 0.5));
        let lift = mk_client("mob_lift_rider", lift_eid, dim, (102.5, 65.0, 100.5));
        let hack = mk_client("mob_speed_hacker", hack_eid, dim, (0.5, 80.0, 200.5));
        for c in [&belt, &lift, &hack] {
            ac_test_set_player_preset(&c.name, AcPreset::Standard);
        }

        // A 3-block bearing arm at (100,64,100), one rider at the arm tip, and a
        // belt rider carried at 1.2 blocks/tick — over twice the walk allowance.
        {
            let mut b = mod_offload_bridge().lock().unwrap_or_else(|e| e.into_inner());
            b.enable_create();
            let shaft = b
                .create_registry()
                .unwrap()
                .default_state("create:shaft")
                .unwrap();
            let mut world = BTreeMap::new();
            world.insert([100, 64, 100], shaft);
            world.insert([101, 64, 100], shaft);
            world.insert([102, 64, 100], shaft);
            let (cid, edits) = b
                .assemble_contraption(
                    dim,
                    [100, 64, 100],
                    [100, 64, 100],
                    &world,
                    ContraptionKind::Bearing {
                        angular_deg_per_tick: 30.0,
                    },
                )
                .unwrap();
            assert_eq!(edits.len(), 3);
            assert!(b.note_contraption_rider(lift_eid, cid, [102.5, 65.0, 100.5]));
            b.note_belt_rider(belt_eid, [1.2, 0.0, 0.0]);
        }

        // Baseline small legal moves: installs the per-eid anti-cheat entries the
        // carry grant then lands in.
        for c in [&belt, &lift, &hack] {
            let v = ac_check_move(c, (0.5, 80.0, 0.5), (0.6, 80.0, 0.5), false);
            assert!(matches!(v, AcMoveVerdict::Accept { .. }));
        }

        // Three sustained carried ticks: each grants the exact delta, every fed
        // move must be accepted with the on-ground claim intact.
        let mut belt_pos = (0.5, 80.0, 0.5);
        let mut lift_from = [102.5, 65.0, 100.5];
        for _ in 0..3 {
            mod_offload_tick();

            let belt_to = (belt_pos.0 + 1.2, belt_pos.1, belt_pos.2);
            let v = ac_check_move(&belt, belt_pos, belt_to, true);
            assert!(
                matches!(v, AcMoveVerdict::Accept { ground: true }),
                "carried belt move must accept with ground intact, got {v:?}"
            );
            belt_pos = belt_to;

            let lift_anchor = mod_offload_bridge().lock().unwrap_or_else(|e| e.into_inner()).contraption_riders
                [&lift_eid]
                .anchor;
            let v = ac_check_move(
                &lift,
                (lift_from[0], lift_from[1], lift_from[2]),
                (lift_anchor[0], lift_anchor[1], lift_anchor[2]),
                true,
            );
            assert!(
                matches!(v, AcMoveVerdict::Accept { ground: true }),
                "carried contraption move must accept with ground intact, got {v:?}"
            );
            lift_from = lift_anchor;
        }
        for eid in [belt_eid, lift_eid] {
            assert_eq!(ac_flag_count(eid, AcCheckId::Movement), 0, "eid {eid}");
            assert_eq!(ac_flag_count(eid, AcCheckId::NoFall), 0, "eid {eid}");
        }

        // The same distance WITHOUT a carry grant still trips the speed check:
        // an uncarried 8-block/tick teleport drains the 40-tick burst credit and
        // gets a setback within a few packets.
        let mut flagged = false;
        let mut hx = 0.5;
        for _ in 0..8 {
            let to = hx + 8.0;
            if matches!(
                ac_check_move(&hack, (hx, 80.0, 200.5), (to, 80.0, 200.5), false),
                AcMoveVerdict::Setback
            ) {
                flagged = true;
            }
            hx = to;
        }
        assert!(flagged, "uncarried speed hack must rubber-band");
        assert!(ac_flag_count(hack_eid, AcCheckId::Movement) > 0);
    }

    #[test]
    fn mod_offload_config_wire_roundtrips_create_and_universal_profiles() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        {
            let mut b = mod_offload_bridge().lock().unwrap_or_else(|e| e.into_inner());
            *b = ModOffloadBridge::new();
            b.enable_create();
            b.load_profiles(mod_profile::builtin_reference_profiles())
                .unwrap();
        }
        let payloads = mod_offload_config_payloads();

        // First frame: the merged `minecraft:block` registry data.
        let (pid, body) = &payloads[0];
        assert_eq!(*pid, mod_wire::CONFIG_REGISTRY_DATA_PACKET_ID);
        let (registry, entries) = mod_wire::decode_config_registry_data_0x07(body).unwrap();
        assert_eq!(registry, "minecraft:block");
        let expected_names: Vec<String> = {
            let b = mod_offload_bridge().lock().unwrap_or_else(|e| e.into_inner());
            let mut names: Vec<String> = b
                .create_registry()
                .unwrap()
                .blocks()
                .iter()
                .map(|d| d.id.clone())
                .collect();
            names.extend(b.universal.as_ref().unwrap().registry().blocks().iter().map(|d| d.id.clone()));
            names
        };
        assert_eq!(entries, expected_names);

        // Then one sync sequence: a single start naming the registry, its
        // snapshot, and a single completion.
        let channels = [
            create_wire::CHANNEL_FROZEN_REGISTRY_SYNC_START,
            create_wire::CHANNEL_FROZEN_REGISTRY,
            create_wire::CHANNEL_FROZEN_REGISTRY_SYNC_COMPLETED,
        ];
        let frames = &payloads[1..];
        assert_eq!(frames.len(), 3, "one start, one snapshot, one completion");
        let mut decoded = Vec::with_capacity(frames.len());
        for (i, (pid, body)) in frames.iter().enumerate() {
            assert_eq!(*pid, CONFIG_CUSTOM_PAYLOAD_ID);
            let mut cursor = 1usize;
            let channel =
                mod_wire::read_mc_string(body, &mut cursor, mod_wire::MAX_REGISTRY_DATA_NAME_LEN)
                    .unwrap();
            assert_eq!(channel, channels[i]);
            decoded.push((channel, body[cursor..].to_vec()));
        }

        // The start payload lists every registry in the stream: exactly one,
        // `minecraft:block`.
        let mut start_cursor = 0usize;
        assert_eq!(
            mod_wire::read_varint(&decoded[0].1, &mut start_cursor),
            Some(1)
        );
        assert_eq!(
            mod_wire::read_mc_string(
                &decoded[0].1,
                &mut start_cursor,
                mod_wire::MAX_REGISTRY_DATA_NAME_LEN
            )
            .as_deref(),
            Some("minecraft:block")
        );
        assert_eq!(start_cursor, decoded[0].1.len());
        assert!(decoded[2].1.is_empty(), "completion carries no body");

        // The snapshot maps registry-entry ids to block ResourceLocations — the
        // same block list the `0x07` frame above carries, in the same order —
        // not blockstate ids or `ns:block[k=v]` descriptors.
        let payload = mod_wire::FrozenRegistryPayload::decode(&decoded[1].1)
            .expect("valid NeoForge FrozenRegistryPayload");
        assert_eq!(payload.registry_id, "minecraft:block");
        assert!(payload.aliases.is_empty());
        let ids: Vec<(u32, String)> = payload.ids.into_iter().collect();
        assert_eq!(ids.len(), expected_names.len());
        for (index, (runtime_id, entry)) in ids.iter().enumerate() {
            assert_eq!(
                *runtime_id, index as u32,
                "registry-entry ids are dense and ordered like the 0x07 list"
            );
            assert_eq!(entry, &expected_names[index]);
            assert!(
                !entry.contains('['),
                "{entry} is a blockstate descriptor, not a registry entry"
            );
        }

        // Anti-xray tag sync is wired into the load path: `load_profiles` and
        // `declare_tag` fold tag members and name-heuristic blocks into the
        // hidden set themselves — no manual `sync_antixray_tags` call needed.
        //
        // The bridge and the hidden set are two stores, so each is locked in its
        // own scope: the bridge guard is released before the hidden set is read.
        // `quartz_ore` matches the `*_ore` name heuristic, so profile load alone
        // hides it; `loot_vault` shares no ore/chest/barrel substring, so only
        // its `#forge:chests` tag membership can hide it.
        let custom = ModOffloadProfile::from_json(
            br#"{"mod_id":"testmod","blocks":[{"id":"testmod:quartz_ore","role":"decorative"},{"id":"testmod:loot_vault","role":"decorative"}]}"#,
        )
        .unwrap();
        let (quartz_states, vault_states) = {
            let mut b = mod_offload_bridge().lock().unwrap_or_else(|e| e.into_inner());
            b.load_profiles(vec![custom]).unwrap();
            let quartz_states = b.mod_state_ids_for_block("testmod:quartz_ore");
            assert!(!quartz_states.is_empty());
            assert!(quartz_states.iter().all(|st| b.mod_state_ids.contains(st)));
            let vault_states = b.mod_state_ids_for_block("testmod:loot_vault");
            assert!(!vault_states.is_empty());
            assert!(
                vault_states.iter().all(|st| !b.mod_state_ids.contains(st)),
                "loot_vault must not be hidden before its tag is declared"
            );
            (quartz_states, vault_states)
        };
        {
            let extra = hidden_extra().lock().unwrap_or_else(|e| e.into_inner());
            for st in &quartz_states {
                assert!(extra.contains(st));
            }
        }
        {
            let mut b = mod_offload_bridge().lock().unwrap_or_else(|e| e.into_inner());
            b.declare_tag("forge:chests", ["testmod:loot_vault", "minecraft:chest"]);
            b.declare_tag("c:ores", ["minecraft:gold_ore"]);
            assert!(vault_states.iter().all(|st| b.mod_state_ids.contains(st)));
            // The entrypoint stays available for explicit re-syncs and is
            // idempotent once the load path already folded everything in.
            assert_eq!(b.sync_antixray_tags(), 0);
        }
        {
            let extra = hidden_extra().lock().unwrap_or_else(|e| e.into_inner());
            for st in quartz_states.iter().chain(&vault_states) {
                assert!(extra.contains(st));
            }
            if let Some(reg) = breg() {
                for st in 0..reg.state_count() as u32 {
                    if matches!(reg.name_of(st), "minecraft:chest" | "minecraft:gold_ore") {
                        assert!(extra.contains(&st));
                    }
                }
            }
        }
        assert!(HIDDEN_EXTRA_USED.load(Ordering::Relaxed));
    }

    #[test]
    fn mod_offload_empty_bridge_emits_zero_vanilla_packets() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        fresh_bridge();
        assert!(mod_offload_config_payloads().is_empty());
        assert!(!mod_offload_bridge().lock().unwrap_or_else(|e| e.into_inner()).has_work());
        mod_offload_tick();
        let b = mod_offload_bridge().lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(b.ticks_stepped, 0, "empty bridge must be a no-op, not ticked");
    }

    fn create_shaft_state(bridge: &mut ModOffloadBridge) -> u32 {
        bridge.enable_create();
        bridge
            .create_registry()
            .unwrap()
            .default_state("create:shaft")
            .unwrap()
    }

    #[test]
    fn mod_offload_rejects_non_create_states_and_roundtrips_create_state() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();
        // Placement below is the bridge's own factory, so pin cell ownership.
        let _create_owner = MobCreateCellsOwnedByBridge::pinned();

        let mut bridge = ModOffloadBridge::new();
        let shaft = create_shaft_state(&mut bridge);
        let pos = ModBlockPos::new(0, 40, 64, 40);
        let foreign = ModBlockPos::new(0, 41, 64, 40);
        assert!(!bridge.place_create_block(pos, shaft).is_empty() || bridge.placed_create.contains_key(&pos));
        let create_count = bridge.offload.factory().unwrap().kinetic_node_count();
        let foreign_state = DEFAULT_BASE_STATE_ID
            + bridge.create_registry().unwrap().state_count() as u32
            + 128;
        assert!(bridge.place_create_block(foreign, foreign_state).is_empty());
        assert!(!bridge.placed_create.contains_key(&foreign));
        assert_eq!(bridge.offload.factory().unwrap().kinetic_node_count(), create_count);

        let bytes = bridge.save_bytes();
        let mut restored = ModOffloadBridge::new();
        restored.load_bytes(&bytes).unwrap();
        assert_eq!(restored.save_bytes(), bytes);
        assert!(restored.placed_create.contains_key(&pos));
        assert!(!restored.placed_create.contains_key(&foreign));
    }

    #[test]
    fn mod_offload_failed_restore_leaves_running_bridge_bit_for_bit_unchanged() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();
        // Placement below is the bridge's own factory, so pin cell ownership.
        let _create_owner = MobCreateCellsOwnedByBridge::pinned();

        let mut bridge = ModOffloadBridge::new();
        let shaft = create_shaft_state(&mut bridge);
        let pos = ModBlockPos::new(0, 50, 64, 50);
        bridge.place_create_block(pos, shaft);
        bridge.step_tick(7);
        let before = bridge.save_bytes();
        let before_nodes = bridge.offload.factory().unwrap().kinetic_node_count();

        assert!(bridge.load_bytes(&before[..before.len() - 1]).is_err());
        assert_eq!(bridge.save_bytes(), before);
        assert_eq!(bridge.offload.factory().unwrap().kinetic_node_count(), before_nodes);

        let mut trailing = before.clone();
        trailing.push(0);
        assert!(bridge.load_bytes(&trailing).is_err());
        assert_eq!(bridge.save_bytes(), before);

        let canonical = bridge
            .create_registry()
            .unwrap()
            .encode_canonical(shaft)
            .unwrap()
            .to_string();
        let mut duplicate = MOD_OFFLOAD_SAVE_MAGIC.to_vec();
        duplicate.push(MOD_OFFLOAD_SAVE_VERSION);
        mod_wire::write_varint(&mut duplicate, 2);
        for _ in 0..2 {
            mob_w_i32(&mut duplicate, pos.dim);
            mob_w_i32(&mut duplicate, pos.x);
            mob_w_i32(&mut duplicate, pos.y);
            mob_w_i32(&mut duplicate, pos.z);
            mod_wire::write_mc_string(&mut duplicate, &canonical);
        }
        mod_wire::write_varint(&mut duplicate, 0);
        mod_wire::write_varint(&mut duplicate, 0);
        assert!(bridge.load_bytes(&duplicate).is_err());
        assert_eq!(bridge.save_bytes(), before);
    }

    #[test]
    fn mod_offload_restore_replaces_stale_factory_nodes_atomically() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();
        // Placement below is the bridge's own factory, so pin cell ownership.
        let _create_owner = MobCreateCellsOwnedByBridge::pinned();

        let mut saved = ModOffloadBridge::new();
        let shaft = create_shaft_state(&mut saved);
        let kept = ModBlockPos::new(0, 60, 64, 60);
        saved.place_create_block(kept, shaft);
        let bytes = saved.save_bytes();

        let mut live = ModOffloadBridge::new();
        let stale = ModBlockPos::new(0, 61, 64, 60);
        live.place_create_block(kept, shaft);
        live.place_create_block(stale, shaft);
        assert_eq!(live.offload.factory().unwrap().kinetic_node_count(), 2);
        live.load_bytes(&bytes).unwrap();
        assert_eq!(live.offload.factory().unwrap().kinetic_node_count(), 1);
        assert!(live.placed_create.contains_key(&kept));
        assert!(!live.placed_create.contains_key(&stale));
        assert!(live.offload.factory().unwrap().kinetic_solution(stale).is_none());
        assert_eq!(live.save_bytes(), bytes);
    }

    #[test]
    fn mod_offload_save_load_roundtrips_contraption_state() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        // Placement below is the bridge's own factory, so pin cell ownership.
        let _create_owner = MobCreateCellsOwnedByBridge::pinned();
        let mut src = ModOffloadBridge::new();
        src.enable_create();
        let wheel_x = src
            .create_registry()
            .unwrap()
            .with_property(
                src.create_registry()
                    .unwrap()
                    .default_state("create:water_wheel")
                    .unwrap(),
                "facing",
                "east",
            )
            .unwrap();
        let shaft_x = src
            .create_registry()
            .unwrap()
            .with_property(
                src.create_registry()
                    .unwrap()
                    .default_state("create:shaft")
                    .unwrap(),
                "axis",
                "x",
            )
            .unwrap();
        let p_wheel = ModBlockPos::new(0, 0, 64, 0);
        let p_shaft = ModBlockPos::new(0, 1, 64, 0);
        src.place_create_block(p_wheel, wheel_x);
        src.place_create_block(p_shaft, shaft_x);
        let sol = src
            .offload
            .factory()
            .unwrap()
            .kinetic_solution(p_shaft)
            .unwrap();
        assert!(
            sol.speed.abs() > 0.0,
            "water wheel should drive the shaft (kinetic network running)"
        );

        let shaft = src
            .create_registry()
            .unwrap()
            .default_state("create:shaft")
            .unwrap();
        let mut world = BTreeMap::new();
        world.insert([10, 64, 10], shaft);
        world.insert([11, 64, 10], shaft);
        world.insert([12, 64, 10], shaft);
        let (cid, _) = src
            .assemble_contraption(
                DimId::Overworld,
                [10, 64, 10],
                [10, 64, 10],
                &world,
                ContraptionKind::Bearing {
                    angular_deg_per_tick: 15.0,
                },
            )
            .unwrap();
        src.step_tick(1);
        src.step_tick(2);

        let bytes = src.save_bytes();
        assert_eq!(src.save_bytes(), bytes, "save must be byte-deterministic");

        let mut dst = ModOffloadBridge::new();
        dst.load_bytes(&bytes).unwrap();
        // The kinetic network rebuilt: wheel + shaft re-placed and driving.
        let sol = dst
            .offload
            .factory()
            .unwrap()
            .kinetic_solution(p_shaft)
            .unwrap();
        assert!(sol.speed.abs() > 0.0);
        // The contraption came back with pose, kind and blocks intact.
        let restored = dst.offload.assembly(cid).unwrap();
        assert_eq!(restored.block_count(), 3);
        assert!((restored.yaw_deg - 30.0).abs() < 1e-6);
        let snap_src = src
            .offload
            .assembly(cid)
            .unwrap()
            .snapshot(src.create_registry().unwrap());
        let snap_dst = restored.snapshot(dst.create_registry().unwrap());
        assert_eq!(snap_src, snap_dst);
        // And the loaded bridge serializes back to identical bytes.
        assert_eq!(dst.save_bytes(), bytes);
    }

    #[cfg(megu_vanilla_data)]
    #[test]
    fn mega_w3_offload_bridge_applies_contraption_world_edits_and_steps_parallel_deterministically()
    {
        struct StoneTargets(Vec<[i32; 3]>);
        impl ContraptionWorldQuery for StoneTargets {
            fn cell_at(&self, pos: [i32; 3]) -> ActorCell {
                if self.0.contains(&pos) {
                    ActorCell::block("minecraft:stone", true)
                } else {
                    ActorCell::air()
                }
            }
        }

        let _w = world_guard();
        // The placed Create block below only reaches the factory tier while the
        // bridge is the Create cell owner, so pin ownership for both passes.
        let _create_owner = MobCreateCellsOwnedByBridge::pinned();
        let reg = core_create_registry(DEFAULT_BASE_STATE_ID);
        let shaft = reg.default_state("create:shaft").unwrap();
        let wheel = reg.default_state("create:water_wheel").unwrap();
        let stone = name_to_state("minecraft:stone").unwrap();
        let dim = DimId::Overworld;

        // Three drill contraptions in far-apart regions; each drill's swept
        // cell sits one block -X of its anchor and holds real stone written
        // into the live world through the CAS path.
        let anchors = [
            [5_000, 200, 5_000],
            [20_000, 200, 20_000],
            [-15_000, 200, -15_000],
        ];
        let targets: Vec<[i32; 3]> =
            anchors.iter().map(|a| [a[0] - 1, a[1], a[2]]).collect();
        let actor_query = StoneTargets(targets.clone());
        let plant = |targets: &[[i32; 3]]| {
            for &t in targets {
                let old = block_at_dim(dim, t[0], t[1], t[2]);
                assert!(set_block_if_dim(dim, t[0], t[1], t[2], stone, Some(old)));
            }
        };
        plant(&targets);

        let build = |workers: usize| {
            let mut bridge = ModOffloadBridge::new();
            bridge.offload_workers = workers;
            // A placed Create block exercises the factory tier too.
            bridge.place_create_block(ModBlockPos::new(0, 6_000, 64, 6_000), wheel);
            for anchor in anchors {
                let mut blocks = BTreeMap::new();
                blocks.insert(anchor, shaft);
                let (cid, _) = bridge
                    .assemble_contraption(
                        dim,
                        anchor,
                        anchor,
                        &blocks,
                        ContraptionKind::Linear {
                            velocity_per_tick: [0.0, 0.0, 0.0],
                        },
                    )
                    .unwrap();
                assert!(bridge.mount_contraption_actor(
                    cid,
                    ContraptionActor {
                        local: [0, 0, 0],
                        facing: [-1, 0, 0],
                        kind: ContraptionActorKind::MechanicalDrill,
                    },
                ));
            }
            bridge
        };

        // Serial pass: the drill edits must reach the live world — nothing is
        // discarded any more.
        let mut serial = build(1);
        let out = serial.step_tick_with_actor_query(1, Some(&actor_query));
        assert!(out.error.is_none(), "offload step refused: {:?}", out.error);
        assert_eq!(out.world_block_edits.len(), 3);
        assert_eq!(serial.world_block_edits_applied, 3);
        for &t in &targets {
            assert_eq!(
                block_at_dim(dim, t[0], t[1], t[2]),
                0,
                "drill must have broken the stone at {t:?}"
            );
        }

        // Restore the broken cells, then the parallel pass must produce the
        // exact same edit stream and digest.
        plant(&targets);
        let mut parallel = build(8);
        let par_out = parallel.step_tick_with_actor_query(1, Some(&actor_query));
        assert!(par_out.error.is_none(), "offload step refused: {:?}", par_out.error);
        assert_eq!(par_out.world_block_edits, out.world_block_edits);
        assert_eq!(par_out.digest, out.digest);
        assert_eq!(parallel.offload.state_digest(), serial.offload.state_digest());
        assert_eq!(parallel.save_bytes(), serial.save_bytes());
        assert_eq!(
            parallel.world_block_edits_applied,
            serial.world_block_edits_applied
        );
        for &t in &targets {
            assert_eq!(block_at_dim(dim, t[0], t[1], t[2]), 0);
        }
    }

    #[test]
    fn staged_actor_finalize_is_failure_atomic_and_surfaces_overflow_once() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        struct StoneAt;
        impl ContraptionWorldQuery for StoneAt {
            fn cell_at(&self, pos: [i32; 3]) -> ActorCell {
                if pos == [11, 64, 10] {
                    ActorCell::block("minecraft:stone", true)
                } else {
                    ActorCell::air()
                }
            }
        }

        let mut bridge = ModOffloadBridge::new();
        let dim = DimId::from_raw(6);
        let anchor = [10, 64, 10];
        let shaft = bridge
            .create_registry()
            .map(|_| 0)
            .unwrap_or(0);
        let _ = shaft;
        let registry = core_create_registry(DEFAULT_BASE_STATE_ID);
        let shaft = registry.default_state("create:shaft").unwrap();
        let mut blocks = BTreeMap::new();
        blocks.insert(anchor, shaft);
        let (cid, _) = bridge
            .assemble_contraption(
                dim,
                anchor,
                anchor,
                &blocks,
                ContraptionKind::Bearing { angular_deg_per_tick: 0.0 },
            )
            .unwrap();
        assert!(bridge.mount_contraption_actor(
            cid,
            ContraptionActor {
                local: [0, 0, 0],
                facing: [1, 0, 0],
                kind: ContraptionActorKind::MechanicalDrill,
            },
        ));
        let batch = bridge
            .with_contraption(cid, |contraption| {
                contraption.storage = ContraptionStorage::new(0);
                contraption.step_actors_staged(&StoneAt)
            })
            .unwrap();
        assert_eq!(batch.edits.len(), 1);

        bridge.pending_actor_batches.push(PendingActorBatch {
            contraption: cid,
            batch: batch.clone(),
        });
        assert!(bridge.finalize_staged_actor_batches(&[vec![false]]).is_empty());
        assert!(bridge.pending_actor_batches.is_empty());
        assert!(bridge.drain_committed_actor_drops().is_empty());

        bridge.pending_actor_batches.push(PendingActorBatch {
            contraption: cid,
            batch,
        });
        let drops = bridge.finalize_staged_actor_batches(&[vec![true]]);
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].item_id, "minecraft:stone");
        assert_eq!(drops[0].count, 1);
        assert_eq!(bridge.drain_committed_actor_drops(), drops);
        assert!(bridge.drain_committed_actor_drops().is_empty());
    }

    /// Domains, in classification order.
    fn domains_of(bridge: &ModOffloadBridge, block_id: &str) -> Vec<MobGraphDomain> {
        bridge
            .block_domains
            .get(block_id)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Third-party blocks classify from what they *declare*: a blockstate `rpm`
    /// property, a universal role, an anchor role. The flagship Create catalog is
    /// not even armed here, and no `create:` id takes part.
    #[test]
    fn mod_offload_arbitrary_namespace_domains_come_from_declared_facts() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let profile = ModOffloadProfile::from_json(
            br#"{
                "mod_id": "zzzmod",
                "blocks": [
                    {"id": "zzzmod:rotary_shaft", "role": "decorative", "capacity": 8.0,
                     "properties": {"rpm": ["32"]}},
                    {"id": "zzzmod:pipe", "role": "fluid_pipe", "tank_capacity_mb": 2000},
                    {"id": "zzzmod:item_duct", "role": "transport_pipe",
                     "transport_delay_ticks": 2},
                    {"id": "zzzmod:power_bus", "role": "network_cable", "load": 0.5},
                    {"id": "zzzmod:packager", "role": "contraption_anchor"},
                    {"id": "zzzmod:packing_press", "role": "processor",
                     "recipe_types": ["zzzmod:packing"]}
                ]
            }"#,
        )
        .unwrap();
        let mut bridge = ModOffloadBridge::new();
        bridge.load_profiles(vec![profile]).unwrap();

        // Every classified id is the third-party one: none was invented from
        // the built-in catalog.
        assert!(!bridge.block_domains.is_empty());
        assert!(!bridge
            .block_domains
            .keys()
            .any(|id| id.starts_with("create:")));

        // A blockstate `rpm` property is the kinetic fact — not the name.
        assert_eq!(
            domains_of(&bridge, "zzzmod:rotary_shaft"),
            vec![MobGraphDomain::Kinetic]
        );
        let shaft = bridge.behavior.profile("zzzmod:rotary_shaft").unwrap();
        assert_eq!(shaft.kinetic.as_ref().unwrap().base_rpm, Some(32));
        assert_eq!(
            shaft.provenance_of("kinetic"),
            Some(BehaviorProvenance::Datastate)
        );

        assert_eq!(
            domains_of(&bridge, "zzzmod:pipe"),
            vec![MobGraphDomain::Fluid]
        );
        // Carrying items and routing them by address are separate bridge
        // domains, both selected by the one declared role.
        assert_eq!(
            domains_of(&bridge, "zzzmod:item_duct"),
            vec![MobGraphDomain::Item, MobGraphDomain::Logistics]
        );
        assert_eq!(
            domains_of(&bridge, "zzzmod:power_bus"),
            vec![MobGraphDomain::Energy]
        );
        assert_eq!(
            domains_of(&bridge, "zzzmod:packing_press"),
            vec![MobGraphDomain::Item]
        );
        // An anchor hosts no graph of its own but glues its neighbours.
        assert!(domains_of(&bridge, "zzzmod:packager").is_empty());
        assert!(bridge.glue_blocks.contains("zzzmod:packager"));
        assert!(!bridge.glue_blocks.contains("zzzmod:pipe"));
    }

    /// Route lookups, in canonical order.
    #[cfg(feature = "mod-suite")]
    fn routed_targets(
        bridge: &ModOffloadBridge,
        feature_id: &str,
    ) -> Vec<mod_offload::kernel_router::UniversalKernelKind> {
        bridge
            .routing
            .routed
            .iter()
            .filter(|binding| binding.feature_id == feature_id)
            .map(|binding| binding.target)
            .collect()
    }

    /// The same declared capabilities reach the same kernels under two unrelated
    /// namespaces, and a tick with no attached runtime leaves the deterministic
    /// save bytes untouched.
    #[cfg(feature = "mod-suite")]
    #[test]
    fn mod_offload_arbitrary_namespace_routes_through_kernel_router() {
        use mod_offload::kernel_router::{GraphDomain, UniversalKernelKind};

        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let declared = |namespace: &str| {
            ModOffloadProfile::from_json(
                format!(
                    r#"{{"mod_id": "{namespace}", "blocks": [
                        {{"id": "{namespace}:pipe", "role": "fluid_pipe"}},
                        {{"id": "{namespace}:item_duct", "role": "transport_pipe"}},
                        {{"id": "{namespace}:power_bus", "role": "network_cable"}}
                    ]}}"#
                )
                .as_bytes(),
            )
            .unwrap()
        };
        let mut bridge = ModOffloadBridge::new();
        bridge
            .load_profiles(vec![declared("zzzmod"), declared("yyyymod")])
            .unwrap();

        let fluid = UniversalKernelKind::GraphNetwork(GraphDomain::Fluid);
        let logistics = UniversalKernelKind::GraphNetwork(GraphDomain::Logistics);
        let energy = UniversalKernelKind::GraphNetwork(GraphDomain::Energy);
        assert_eq!(routed_targets(&bridge, "zzzmod:pipe"), vec![fluid]);
        assert_eq!(
            routed_targets(&bridge, "zzzmod:item_duct"),
            vec![logistics, logistics],
            "item movement and address routing are two capabilities, one kernel"
        );
        assert_eq!(routed_targets(&bridge, "zzzmod:power_bus"), vec![energy]);

        // Namespace independence: identical facts, identical kernels.
        for name in ["pipe", "item_duct", "power_bus"] {
            assert_eq!(
                routed_targets(&bridge, &format!("zzzmod:{name}")),
                routed_targets(&bridge, &format!("yyyymod:{name}")),
                "{name} must route by facts, not by namespace"
            );
        }
        assert!(bridge.routing.unrouted.is_empty());
        // Every route is filed under the namespace its block declares.
        assert!(bridge
            .routing
            .routed
            .iter()
            .all(|binding| binding.mod_id == mob_namespace(&binding.feature_id)));

        // The router is wired into the tick seam but attaches no runtime yet, so
        // it advances nothing and cannot perturb the deterministic tick.
        let before = bridge.save_bytes();
        bridge.step_tick(3);
        assert_eq!(bridge.routing.nodes_ticked, 0);
        assert_eq!(bridge.save_bytes(), before);
    }

    /// Restores the published-table slot even when the assertion below panics.
    #[cfg(feature = "mod-suite")]
    struct RestoreJarTable;

    #[cfg(feature = "mod-suite")]
    impl std::ops::Drop for RestoreJarTable {
        fn drop(&mut self) {
            live_mod_publish_block_registry(None);
        }
    }

    /// `universal_base()` follows the published JAR-first table, not the
    /// 31-block built-in catalog: a JAR-declared block keeps its state ids and
    /// the universal runtime starts strictly after them.
    #[cfg(feature = "mod-suite")]
    #[test]
    fn mod_offload_universal_base_follows_published_jar_first_registry() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let catalog = core_create_registry(DEFAULT_BASE_STATE_ID);
        let mut defs = create_adapter::blockstates::core_create_block_defs();
        defs.push(create_adapter::blockstates::BlockDef {
            id: "zzzmod:rotary_shaft".to_string(),
            properties: vec![PropertyDef::new("axis", &["x", "y", "z"])],
            load_factor: 0.0,
            capacity_factor: 8.0,
            role: CreateBlockRole::Shaft,
        });
        let published = create_adapter::blockstates::create_jar_first_registry(
            DEFAULT_BASE_STATE_ID,
            &defs,
            &BTreeMap::new(),
        )
        .unwrap();
        let published_states = published.registry().state_count() as u32;
        assert!(
            published_states > catalog.state_count() as u32,
            "the JAR table must carry a block the catalog does not"
        );
        live_mod_publish_block_registry(Some(published));
        let _restore = RestoreJarTable;

        let mut bridge = ModOffloadBridge::new();
        assert_eq!(
            bridge.universal_base(),
            DEFAULT_BASE_STATE_ID + published_states,
            "the anchor is the published table, not the catalog"
        );
        // The universal runtime lands strictly after every published block
        // state, so no profile block can shadow a JAR block's ids.
        bridge
            .load_profiles(vec![mod_profile::pipez_class_profile()])
            .unwrap();
        assert_eq!(
            bridge
                .universal
                .as_ref()
                .unwrap()
                .registry()
                .base_state_id(),
            DEFAULT_BASE_STATE_ID + published_states
        );
        // The published block is part of the bridge's modded id space even
        // though no factory is armed and no profile declares it.
        assert_eq!(
            bridge.mod_state_ids_for_block("zzzmod:rotary_shaft").len(),
            3
        );
        assert!(!bridge
            .block_domains
            .keys()
            .any(|id| id.starts_with("create:")));
    }

    /// A 2x3 vertical aperture pair between the Overworld and the Nether —
    /// the same shape the Aeronautics portal tests register.
    #[cfg(feature = "mod-suite")]
    fn portal_gate_link(gate_id: u64) -> ModOffloadPortalGateLink {
        use mod_offload::portal_link::PortalPlaneFrame;

        let source = PortalPlaneFrame::new(
            [100.0, 70.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0],
            1.0,
            1.5,
        )
        .expect("a 2x3 vertical aperture is a valid frame");
        let target = PortalPlaneFrame::new(
            [500.0, 70.0, 0.0],
            [0.0, 0.0, -1.0],
            [0.0, 1.0, 0.0],
            1.0,
            1.5,
        )
        .expect("the mirrored aperture is a valid frame");
        ModOffloadPortalGateLink::new(
            gate_id,
            DimId::Overworld.raw() as i32,
            DimId::Nether.raw() as i32,
            source,
            target,
        )
        .expect("a 2x3 aperture pair is a valid link")
    }

    /// One gate upsert lands in BOTH the Aeronautics crossing table and the
    /// offload factory's gate table; removing it clears both plus the bridge's
    /// own record.
    #[cfg(feature = "mod-suite")]
    #[test]
    fn mod_offload_portal_gate_upsert_and_remove_link_both_consumers() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();
        // The bridge's own factory is the consumer under test.
        let _create_owner = MobCreateCellsOwnedByBridge::pinned();

        fresh_bridge();
        {
            let mut bridge = mod_offload_bridge()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            bridge.enable_create();
        }
        *aeronautics_bridge_raw()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = AeronauticsRuntimeBridge::new();

        let link = portal_gate_link(7);
        let tags = mod_offload_upsert_portal_gate(link).expect("gate accepted");
        assert!(tags.is_empty(), "no placed cells means no kinetic diffs");

        {
            let aero = aeronautics_bridge_raw()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert_eq!(aero.portal_links().gate(7), Some(&link));
        }
        {
            let bridge = mod_offload_bridge_raw()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert_eq!(bridge.portal_gates.get(&7), Some(&link));
            let factory = bridge.offload.factory().expect("create factory armed");
            assert_eq!(factory.portal_links().gate(7), Some(&link));
        }

        let (live, diffs) = mod_offload_remove_portal_gate(7);
        assert!(live, "the gate was registered on both consumers");
        assert!(diffs.is_empty());

        {
            let aero = aeronautics_bridge_raw()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert!(aero.portal_links().gate(7).is_none());
        }
        {
            let bridge = mod_offload_bridge_raw()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert!(!bridge.portal_gates.contains_key(&7));
            let factory = bridge.offload.factory().expect("create factory armed");
            assert!(factory.portal_links().gate(7).is_none());
        }
    }

    #[test]
    fn mod_offload_tick_drains_and_spawns_committed_actor_drops() {
        let _guard = crate::world_guard();
        fresh_bridge();
        let Some(stone_item) = name_to_item("minecraft:stone") else {
            return;
        };
        let drops_before = drops().lock().unwrap_or_else(|e| e.into_inner()).len();
        {
            let mut bridge = mod_offload_bridge()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            bridge.committed_actor_drops.push(WorldItemDrop {
                pos: ModBlockPos::new(DimId::Overworld.raw() as i32, 4, 65, 4),
                item_id: "minecraft:stone".to_string(),
                count: 70,
            });
            bridge.committed_actor_drops.push(WorldItemDrop {
                pos: ModBlockPos::new(DimId::Overworld.raw() as i32, 4, 65, 4),
                item_id: "nonexistent_mod:ghost_item".to_string(),
                count: 3,
            });
            bridge.committed_actor_drops.push(WorldItemDrop {
                pos: ModBlockPos::new(DimId::Overworld.raw() as i32, 4, 65, 4),
                item_id: "minecraft:stone".to_string(),
                count: 0,
            });
        }

        mod_offload_tick();

        {
            let bridge = mod_offload_bridge_raw()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert!(
                bridge.committed_actor_drops.is_empty(),
                "mod_offload_tick must drain committed overflow drops"
            );
        }

        let spawned: Vec<Drop> = {
            let mut pool = drops().lock().unwrap_or_else(|e| e.into_inner());
            pool.split_off(drops_before)
        };
        assert_eq!(spawned.len(), 2, "70 stone must split into 64 + 6 stacks");
        let total: u32 = spawned.iter().map(|d| u32::from(d.cnt)).sum();
        assert_eq!(total, 70);
        assert!(spawned.iter().all(|d| d.item == stone_item));
    }

    #[test]
    fn mod_offload_select_crop_drop_prefers_non_seed_and_sums_duplicates() {
        let mk = |item: &str, count: i32| crate::chest_loot::LootItem {
            item: item.to_string(),
            count,
            enchantment: None,
            damage: 0,
            potion: None,
            stew_effects: Vec::new(),
            exploration_map: None,
            components: BTreeMap::new(),
        };
        assert_eq!(mob_select_crop_drop(&[]), None);
        assert_eq!(mob_select_crop_drop(&[mk("minecraft:wheat", 0)]), None);
        assert_eq!(
            mob_select_crop_drop(&[
                mk("minecraft:wheat_seeds", 2),
                mk("minecraft:wheat", 1),
                mk("minecraft:wheat", 2),
            ]),
            Some(("minecraft:wheat".to_string(), 3))
        );
        assert_eq!(
            mob_select_crop_drop(&[mk("minecraft:wheat_seeds", 2)]),
            Some(("minecraft:wheat_seeds".to_string(), 2))
        );
    }

    #[test]
    fn mod_offload_crop_cell_derives_age_domain_from_registry() {
        let Some(reg) = breg() else {
            return;
        };
        let stone = reg.state_of("minecraft:stone", None);
        assert_eq!(mob_prop_max_u8(reg, stone, "age"), None);
        assert_eq!(mob_crop_cell(reg, stone, "minecraft:stone"), None);

        let wheat_base = reg.state_of("minecraft:wheat", None);
        if reg.get_prop(wheat_base, "age").is_some() {
            assert_eq!(mob_prop_max_u8(reg, wheat_base, "age"), Some(7));
            let ripe = reg.with_prop(wheat_base, "age", "7");
            let young = reg.with_prop(wheat_base, "age", "2");
            let ripe_cell = mob_crop_cell(reg, ripe, "minecraft:wheat")
                .expect("wheat must resolve via registry age domain and crop data");
            assert_eq!(ripe_cell.age, 7);
            assert_eq!(ripe_cell.max_age, 7);
            assert!(ripe_cell.drop_count >= 1);
            let young_cell = mob_crop_cell(reg, young, "minecraft:wheat")
                .expect("immature wheat still exposes its age/max_age");
            assert_eq!(young_cell.age, 2);
            assert_eq!(young_cell.max_age, 7);
        }
    }
}
