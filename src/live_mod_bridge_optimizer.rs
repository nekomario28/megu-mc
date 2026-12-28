// SPDX-License-Identifier: LGPL-3.0-or-later
// ===========================================================================
// AUTO-OPT: generic mod auto-optimizer + lazy catch-up + colossal/forge
// ===========================================================================

// Memoizer machine kinds are derived from the machine's own recipe-type set
// (`live_machine_kind_key`), so two machines with different bindings never
// share a `(kind, fingerprint)` cache entry.

/// Process-wide auto-optimizer state backing live mod machine work:
/// recipe lookups memoized per `(kind, input-fingerprint)`, per-machine
/// poll cadences on the `1 -> 2 -> 4 -> 8 -> 20` backoff ladder, plus the
/// delta coalescer and bulk-section batcher the `live_opt_wire` helpers
/// expose to high-frequency mod sync traffic and bulk world edits.
#[cfg(feature = "mod-suite")]
struct LiveModAutoOptimizer {
    /// `(machine_kind, fingerprint) -> matched recipe index`. Misses are
    /// cached on equal footing, so an idle depot holding unmatched items
    /// rescans the recipe table exactly once until its contents change.
    recipes: AutoRecipeMemoizer<u32>,
    /// Per-machine poll cadence keyed by [`pack_machine_key`].
    backoff: AdaptivePollBackoff,
    /// Byte-identical sync-payload suppression + distance-tier throttle.
    coalescer: AutoDeltaCoalescer,
    /// Burst `set_block` coalescing into one update per 16³ section.
    batcher: AutoBulkSectionBatcher,
    /// `registry_revision` `item_tags` was exported at (`None` = never).
    tag_rev: Option<u64>,
    /// Flat item-tag member sets snapshot. The recipe matcher reads this
    /// inside [`AutoRecipeMemoizer::lookup_or_compute`] — keeping the
    /// compute closure free of suite-lock acquisitions is what lets the
    /// optimizer lock be held across it without ever forming a
    /// `suite -> optimizer` / `optimizer -> suite` cycle.
    item_tags: Arc<TagIndex>,
}

#[cfg(feature = "mod-suite")]
impl LiveModAutoOptimizer {
    fn new() -> Self {
        Self {
            recipes: AutoRecipeMemoizer::new(),
            backoff: AdaptivePollBackoff::new(),
            coalescer: AutoDeltaCoalescer::new(),
            batcher: AutoBulkSectionBatcher::new(),
            tag_rev: None,
            item_tags: Arc::new(BTreeMap::new()),
        }
    }
}

#[cfg(feature = "mod-suite")]
fn live_auto_optimizer() -> &'static Mutex<LiveModAutoOptimizer> {
    static OPT: OnceLock<Mutex<LiveModAutoOptimizer>> = OnceLock::new();
    OPT.get_or_init(|| Mutex::new(LiveModAutoOptimizer::new()))
}

/// Backoff table key for the machine at `pos` — `pack_machine_key` is
/// many-to-one by design: a collision only shares a cadence between two
/// positions, degrading the optimization rather than breaking it.
#[cfg(feature = "mod-suite")]
fn live_auto_machine_key(pos: FactoryPos) -> u64 {
    pack_machine_key(pos.dim, pos.x, pos.y, pos.z)
}

/// Whether the machine at `pos` should do its per-tick work on `tick`:
/// idle machines slide down the `1 -> 2 -> 4 -> 8 -> 20` ladder so a
/// depot holding unmatched items costs one backoff probe most ticks.
#[cfg(feature = "mod-suite")]
fn live_auto_machine_should_tick(pos: FactoryPos, tick: u64) -> bool {
    live_auto_optimizer()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .backoff
        .should_tick(live_auto_machine_key(pos), tick)
}

/// Report whether a granted poll changed observable machine state —
/// `true` snaps the cadence back to every tick, four consecutive `false`
/// advance one ladder step.
#[cfg(feature = "mod-suite")]
fn live_auto_machine_record(pos: FactoryPos, changed: bool) {
    live_auto_optimizer()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .backoff
        .record_tick_result(live_auto_machine_key(pos), changed);
}

/// Drop the cadence entry for a machine whose tracked slot vanished.
#[cfg(feature = "mod-suite")]
fn live_auto_machine_remove(pos: FactoryPos) {
    live_auto_optimizer()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .backoff
        .remove(live_auto_machine_key(pos));
}

/// Dirty-event wake for a batch of positions: inventory or structure
/// writes snap every listed machine's cadence back to 1 so a machine fed
/// while asleep never waits out its current ladder step.
#[cfg(feature = "mod-suite")]
fn live_auto_machine_wake_positions(positions: &[FactoryPos]) {
    if positions.is_empty() {
        return;
    }
    let keys: Vec<u64> = positions
        .iter()
        .map(|p| live_auto_machine_key(*p))
        .collect();
    live_auto_optimizer()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .backoff
        .wake_neighbors(&keys);
}

/// Stable fingerprint of a held-slot item multiset: `BTreeMap` ordering
/// makes equal contents hash equal regardless of seat order.
#[cfg(feature = "mod-suite")]
fn live_fingerprint_held_items(items: &[i64]) -> u64 {
    let mut counts: BTreeMap<u32, u32> = BTreeMap::new();
    for &item in items {
        if let Ok(id) = u32::try_from(item) {
            *counts.entry(id).or_insert(0) += 1;
        }
    }
    let slots: Vec<(u32, u32)> = counts.into_iter().collect();
    fingerprint_item_slots(&slots)
}

/// `live_create_ingredient_matches` resolved against a pinned flat tag
/// snapshot instead of the suite lock — the lock-free variant the
/// memoized recipe matcher runs inside `lookup_or_compute`.
#[cfg(feature = "mod-suite")]
fn live_create_ingredient_matches_tags(
    ingredient: &LiveCreateIngredient,
    item: i64,
    tags: &TagIndex,
) -> bool {
    match ingredient {
        LiveCreateIngredient::Item(id) => u32::try_from(item).ok() == Some(*id),
        LiveCreateIngredient::Tag(tag) => item_to_name(item).is_some_and(|name| {
            tags.get(tag.as_str())
                .or_else(|| tags.get(&canonical_common_tag_id(tag)))
                .is_some_and(|members| members.contains(name))
        }),
    }
}

/// Recipe match for a live mod machine, memoized per
/// `(machine_kind, held-items fingerprint)`. `compute` resolves the
/// recipe index against the pinned tag snapshot — it is the only code
/// that runs under the optimizer lock, and the snapshot refresh above
/// happens across sequential (never nested) suite/optimizer holds, so no
/// lock cycle exists even while a JAR rescan bumps `registry_revision`
/// mid-tick. A revision change invalidates the whole memo table here:
/// recipe/tag tables only ever move under `scan_mods_dir`, which bumps
/// the same counter.
#[cfg(feature = "mod-suite")]
fn live_auto_recipe_lookup(
    machine_kind: u32,
    fingerprint: u64,
    compute: impl FnOnce(&TagIndex) -> Option<u32>,
) -> Option<u32> {
    let rev = live_mod_suite()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .registry_revision;
    let stale = live_auto_optimizer()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tag_rev
        != Some(rev);
    if stale {
        let flat = live_mod_suite()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unified_tags
            .export_flat(TagDomain::Item);
        let mut opt = live_auto_optimizer()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        opt.item_tags = Arc::new(flat);
        opt.tag_rev = Some(rev);
        opt.recipes.invalidate_all();
    }
    let tags = live_auto_optimizer()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .item_tags
        .clone();
    live_auto_optimizer()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .recipes
        .lookup_or_compute(machine_kind, fingerprint, || compute(&tags))
}

/// Live `lazy_catchup` wiring: `CatchUpLimits` gated by
/// `MEGU_LAZY_CATCHUP` (fail-closed `enabled: false` out of the box for
/// strict Vanilla parity — every `catch_up_*` still clamps the delta
/// through `effective_delta`, so a disabled state is a true no-op), plus
/// the bounded `HeadlessFactoryRegistry` for unloaded-chunk factory
/// accumulation.
#[cfg(feature = "mod-suite")]
struct LiveLazyCatchUpState {
    limits: CatchUpLimits,
    factories: HeadlessFactoryRegistry,
    /// Chunk -> tick it left the warm set; read back on re-warm as the
    /// catch-up delta so unloaded time is settled exactly once.
    cold_since: HashMap<(i32, i32), u64>,
    /// Registered headless node_id -> its chunk (the registry's node map
    /// is private, so removal-by-chunk needs this side index).
    factory_chunks: HashMap<u64, (i32, i32)>,
}

#[cfg(feature = "mod-suite")]
impl Default for LiveLazyCatchUpState {
    fn default() -> Self {
        Self {
            limits: CatchUpLimits::default(),
            factories: HeadlessFactoryRegistry::new(),
            cold_since: HashMap::new(),
            factory_chunks: HashMap::new(),
        }
    }
}

#[cfg(feature = "mod-suite")]
fn live_lazy_catchup_state() -> &'static Mutex<LiveLazyCatchUpState> {
    static STATE: OnceLock<Mutex<LiveLazyCatchUpState>> = OnceLock::new();
    STATE.get_or_init(|| {
        let enabled = std::env::var("MEGU_LAZY_CATCHUP")
            .map(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
            .unwrap_or(false);
        Mutex::new(LiveLazyCatchUpState {
            limits: CatchUpLimits {
                enabled,
                ..CatchUpLimits::default()
            },
            factories: HeadlessFactoryRegistry::new(),
            cold_since: HashMap::new(),
            factory_chunks: HashMap::new(),
        })
    })
}

/// A forge registered in the live bridge: the `MultiBlockForgeRuntime`
/// behind the bus endpoint plus the spec it validated against, so
/// revalidation, breath application and tick stepping reuse the same
/// objects the hopper path feeds.
#[cfg(feature = "mod-suite")]
struct LiveForgeEntry {
    spec: MultiBlockForgeSpec,
    runtime: Arc<Mutex<MultiBlockForgeRuntime>>,
}

/// Live registry for `colossal_and_forge`: registered forge runtimes
/// (each also published as an `ItemTransferHandler` on `live_cap_bus`),
/// multi-part hitbox layouts for ray hit-tests, breath specs for cone
/// sweeps, and a `registry_revision`-keyed inverted block-tag export for
/// `BlockProbe` tag expectations.
#[cfg(feature = "mod-suite")]
#[derive(Default)]
struct LiveColossalAndForgeRegistry {
    forges: HashMap<BlockCoord, LiveForgeEntry>,
    hitboxes: HashMap<String, MultiPartHitbox>,
    breaths: HashMap<String, ElementalBreathSpec>,
    /// `registry_revision` `block_member_tags` was built at.
    tag_rev: Option<u64>,
    /// Inverted block-tag export: member block id -> every tag it
    /// carries (`export_flat` stores `forge:`/`neoforge:` aliases for
    /// `c:` tags, so all spellings land in the same member sets).
    block_member_tags: HashMap<String, BTreeSet<String>>,
}

#[cfg(feature = "mod-suite")]
fn live_colossal_registry() -> &'static Mutex<LiveColossalAndForgeRegistry> {
    static REG: OnceLock<Mutex<LiveColossalAndForgeRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(LiveColossalAndForgeRegistry::default()))
}

/// Snapshot matching coordinates before running work that re-enters the registry.
#[cfg(feature = "mod-suite")]
fn live_forge_cores(matches: impl Fn(&BlockCoord) -> bool) -> Vec<BlockCoord> {
    live_colossal_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .forges
        .keys()
        .filter(|coord| matches(coord))
        .cloned()
        .collect()
}

#[cfg(feature = "mod-suite")]
fn live_revalidate_forges(matches: impl Fn(&BlockCoord) -> bool) {
    for coord in live_forge_cores(matches) {
        if let Some(dim) = live_dim_for_coord(&coord) {
            let _ = live_forge_revalidate(dim, coord.x, coord.y, coord.z);
        }
    }
}

/// `BlockProbe` for the world cell at `pos` in `dim`: the live block id
/// (JAR registry-plan states first, then the `BReg` name table that
/// covers vanilla + Create states) plus every block-domain tag the id
/// carries, read off the flat-export snapshot pinned to
/// `registry_revision`. `None` when the state resolves to no id —
/// `ForgeCellExpect::Air` accepts exactly that answer, so unloaded or
/// unresolvable cells behave like air rather than failing the pattern.
/// All suite/registry holds are sequential (never nested).
#[cfg(feature = "mod-suite")]
fn live_block_probe(dim: DimId, pos: [i32; 3]) -> Option<BlockProbe> {
    let st = block_at_dim(dim, pos[0], pos[1], pos[2]);
    let id =
        live_mod_name_for_state(st).or_else(|| breg().map(|reg| reg.name_of(st).to_string()))?;
    if id.is_empty() {
        return None;
    }
    let rev = live_mod_suite()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .registry_revision;
    let stale = live_colossal_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tag_rev
        != Some(rev);
    if stale {
        let flat = live_mod_suite()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unified_tags
            .export_flat(TagDomain::Block);
        let mut reg = live_colossal_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        reg.block_member_tags.clear();
        for (tag, members) in flat {
            for member in members {
                reg.block_member_tags
                    .entry(member)
                    .or_default()
                    .insert(tag.clone());
            }
        }
        reg.tag_rev = Some(rev);
    }
    let tags = live_colossal_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .block_member_tags
        .get(&id)
        .cloned()
        .unwrap_or_default();
    Some(BlockProbe { id, tags })
}

// ---------------------------------------------------------------------------
// live_opt_wire surface: auto-optimizer, lazy catch-up, colossal + forge
// entry points. Consumers are live_create_*, live_mod_tick and the
// world-write hooks; the rest is the spec'd surface other subsystems call
// when their event arrives (an unloaded chunk returning, a forge block
// forming, a colossal entity being ray-tested).
// ---------------------------------------------------------------------------

/// Point-in-time diagnostic snapshot of the live auto-optimizer —
/// memoizer, backoff, coalescer and batcher counters in one read so
/// a single probe shows whether the optimizer is saving work or just
/// costing hash-map lookups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg(feature = "mod-suite")]
pub(crate) struct LiveAutoOptimizerStats {
    pub memo_hits: u64,
    pub memo_negative_hits: u64,
    pub memo_misses: u64,
    pub memo_evictions: u64,
    pub memo_len: usize,
    pub backoff_tracked: u64,
    pub backoff_sleeping: u64,
    pub backoff_ticks_saved: u64,
    pub coalesce_sent: u64,
    pub coalesce_dropped_duplicate: u64,
    pub coalesce_throttled: u64,
    pub bulk_raw_writes: u64,
    pub bulk_coalesced_writes: u64,
    pub bulk_cancelled_writes: u64,
    pub bulk_sections_touched: u64,
}

/// Combined counters across all four auto-optimizer subsystems.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_auto_optimizer_stats() -> LiveAutoOptimizerStats {
    let opt = live_auto_optimizer()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let memo = opt.recipes.stats();
    let backoff = opt.backoff.stats();
    let coalesce = opt.coalescer.stats();
    let bulk = opt.batcher.stats();
    LiveAutoOptimizerStats {
        memo_hits: memo.hits,
        memo_negative_hits: memo.negative_hits,
        memo_misses: memo.misses,
        memo_evictions: memo.evictions,
        memo_len: opt.recipes.len(),
        backoff_tracked: backoff.total_tracked,
        backoff_sleeping: backoff.sleeping_count,
        backoff_ticks_saved: backoff.ticks_saved,
        coalesce_sent: coalesce.sent,
        coalesce_dropped_duplicate: coalesce.dropped_duplicate,
        coalesce_throttled: coalesce.throttled_distance,
        bulk_raw_writes: bulk.raw_writes,
        bulk_coalesced_writes: bulk.coalesced_writes,
        bulk_cancelled_writes: bulk.cancelled_writes,
        bulk_sections_touched: bulk.sections_touched,
    }
}

/// Reset the optimizer to empty — memoized recipes, cadences,
/// coalescer sources and pending section batches all drop. Tests use
/// it to keep process-global state from leaking across cases.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_auto_optimizer_reset() {
    *live_auto_optimizer()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = LiveModAutoOptimizer::new();
    LIVE_MOD_BLOCK_HOOKS_ACTIVE.store(false, Ordering::Relaxed);
}

/// Delta-coalescer gate for a live mod sync source: `tier` encodes
/// `0=Near, 1=Mid, 2=Far, other=OutOfRange`. `true` iff `payload`
/// should ship this tick — byte-identical repeats and within-window
/// churn are suppressed.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_delta_should_emit(
    source_id: u64,
    payload: &[u8],
    current_tick: u64,
    tier: u8,
) -> bool {
    let tier = match tier {
        0 => DistanceTier::Near,
        1 => DistanceTier::Mid,
        2 => DistanceTier::Far,
        _ => DistanceTier::OutOfRange,
    };
    matches!(
        live_auto_optimizer()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .coalescer
            .should_emit(source_id, payload, current_tick, tier),
        EmitDecision::Send
    )
}

/// Queue a light-relevant bulk world write into the section batcher.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_bulk_record_set_block(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    old_state: u32,
    new_state: u32,
) {
    if !LIVE_MOD_BLOCK_HOOKS_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    live_auto_optimizer()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .batcher
        .record_set_block(dim.raw() as i32, x, y, z, old_state, new_state);
    live_mod_tick_arm();
}

/// Queue a provably-light-stable bulk write (batch reports clean
/// lighting when nothing else set it).
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_bulk_record_set_block_unlit(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    old_state: u32,
    new_state: u32,
) {
    if !LIVE_MOD_BLOCK_HOOKS_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    live_auto_optimizer()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .batcher
        .record_set_block_unlit(dim.raw() as i32, x, y, z, old_state, new_state);
    live_mod_tick_arm();
}

/// Drain every pending section batch — one net cell write per
/// position, last-write-wins, `A -> B -> A` pairs already cancelled.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_bulk_drain() -> Vec<BulkSectionBatch> {
    live_auto_optimizer()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .batcher
        .drain_section_batches()
}

/// Whether O(1) unloaded-chunk catch-up is armed
/// (`MEGU_LAZY_CATCHUP` or the explicit API below).
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_lazy_catchup_enabled() -> bool {
    live_lazy_catchup_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .limits
        .enabled
}

/// Explicit arming switch over the fail-closed default — the
/// programmatic equivalent of `MEGU_LAZY_CATCHUP=1`.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_lazy_catchup_set_enabled(enabled: bool) {
    live_lazy_catchup_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .limits
        .enabled = enabled;
    if enabled {
        live_mod_tick_arm();
    }
}

/// O(1) furnace catch-up for `delta_ticks` of unloaded time, bounded
/// by the live `CatchUpLimits` (disabled -> the state echoes back
/// with zero work reported).
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_lazy_catchup_furnace(
    state: &FurnaceCatchUpState,
    delta_ticks: u64,
) -> FurnaceCatchUpReport {
    let limits = live_lazy_catchup_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .limits;
    catch_up_furnace(&limits, state, delta_ticks)
}

/// Deterministic growth-stage catch-up for an unloaded crop/breed —
/// same geometric-wait model the per-tick tick would produce.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_lazy_catchup_growth(
    current_stage: u8,
    max_stage: u8,
    random_tick_prob_per_tick: f64,
    delta_ticks: u64,
    seed: u64,
) -> u8 {
    let limits = live_lazy_catchup_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .limits;
    catch_up_growth_stage(
        &limits,
        current_stage,
        max_stage,
        random_tick_prob_per_tick,
        delta_ticks,
        seed,
    )
}

/// O(1) cycle-batched catch-up for a declarative machine snapshot.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_lazy_catchup_machine(
    state: &MachineCatchUpState,
    delta_ticks: u64,
) -> MachineCatchUpReport {
    let limits = live_lazy_catchup_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .limits;
    catch_up_machine_batch(&limits, state, delta_ticks)
}

/// Register a headless factory node (bounded by
/// `MAX_HEADLESS_NODES`); `true` on acceptance — duplicate ids and
/// registry overflow report `false`.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_headless_factory_register(node: HeadlessFactoryNode) -> bool {
    let accepted = live_lazy_catchup_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .factories
        .add_node(node)
        .is_ok();
    if accepted {
        live_mod_tick_arm();
    }
    accepted
}

/// Remove a registered node; `true` when it existed.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_headless_factory_remove(node_id: u64) -> bool {
    live_lazy_catchup_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .factories
        .remove_node(node_id)
        .is_ok()
}

/// Registered node count.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_headless_factory_len() -> usize {
    live_lazy_catchup_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .factories
        .len()
}

/// Advance every registered node by `ticks` — sub-item rates carry
/// over in milliper-item units, and the same `effective_delta` gate
/// makes the whole step a no-op while catch-up is disabled. Returns
/// items moved input -> output.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_mod_headless_factory_step(ticks: u64) -> u64 {
    let mut state = live_lazy_catchup_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let limits = state.limits;
    state
        .factories
        .step_headless_factories(&limits, ticks)
        .items_moved
}

/// Register (or replace) a forge core at `(x, y, z)` in `dim` under
/// `spec`: the runtime validates its shell against the live world
/// once, then publishes itself on the capability bus as an
/// `ItemTransferHandler` so vanilla hoppers, Create ducts and
/// cross-mod conduits push recipe inputs and pull smelted outputs
/// with zero extra glue. Returns the initial `structure_valid`
/// verdict — an invalid forge still registers (revalidation later
/// can arm it; breath and smelts stay refused meanwhile).
#[cfg(feature = "mod-suite")]
pub(crate) fn live_forge_register(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    spec: MultiBlockForgeSpec,
) -> bool {
    let coord = live_cap_coord(dim, x, y, z);
    let runtime = Arc::new(Mutex::new(MultiBlockForgeRuntime::new([x, y, z])));
    let valid = runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .revalidate(&spec, &mut |pos| live_block_probe(dim, pos));
    live_cap_bus_guard().register_item_handler(
        coord.clone(),
        Box::new(LiveSharedItemEndpoint {
            inner: runtime.clone(),
        }),
    );
    live_colossal_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .forges
        .insert(coord, LiveForgeEntry { spec, runtime });
    LIVE_MOD_BLOCK_HOOKS_ACTIVE.store(true, Ordering::Relaxed);
    live_cap_bus_arm();
    valid
}

/// Drop the forge at `(x, y, z)`: the bus endpoint unregisters in the
/// same call so no hopper keeps feeding a shadow buffer.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_forge_unregister(dim: DimId, x: i32, y: i32, z: i32) -> bool {
    let coord = live_cap_coord(dim, x, y, z);
    live_cap_bus_guard().unregister_item_handler(&coord);
    let (removed, forges_empty) = {
        let mut reg = live_colossal_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let removed = reg.forges.remove(&coord).is_some();
        (removed, reg.forges.is_empty())
    };
    if removed && forges_empty && !LIVE_MOD_APPLESKIN_ACTIVE.load(Ordering::Relaxed) {
        LIVE_MOD_BLOCK_HOOKS_ACTIVE.store(false, Ordering::Relaxed);
    }
    removed
}

/// Fetch `(spec, runtime)` for a registered forge, or `None`.
#[cfg(feature = "mod-suite")]
fn live_forge_entry(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
) -> Option<(MultiBlockForgeSpec, Arc<Mutex<MultiBlockForgeRuntime>>)> {
    let coord = live_cap_coord(dim, x, y, z);
    live_colossal_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .forges
        .get(&coord)
        .map(|e| (e.spec.clone(), e.runtime.clone()))
}

/// Re-run structure validation against the live world; `None` when
/// no forge is registered there.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_forge_revalidate(dim: DimId, x: i32, y: i32, z: i32) -> Option<bool> {
    let (spec, runtime) = live_forge_entry(dim, x, y, z)?;
    let valid = runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .revalidate(&spec, &mut |pos| live_block_probe(dim, pos));
    Some(valid)
}

/// One forge tick: advances the active smelt, applies idle decay,
/// and starts the next recipe when inputs and heat allow. `None`
/// when no forge is registered there.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_forge_tick(dim: DimId, x: i32, y: i32, z: i32) -> Option<ForgeTickEvents> {
    let (spec, runtime) = live_forge_entry(dim, x, y, z)?;
    let events = runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tick(&spec);
    Some(events)
}

/// Apply `ticks` of `element` breath to the forge at `(x, y, z)`;
/// `None` when unregistered, `Some(false)` when the structure is
/// invalid or the element is not in `spec.heat_elements`.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_forge_apply_breath(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    element: ElementKind,
    ticks: u32,
) -> Option<bool> {
    let (spec, runtime) = live_forge_entry(dim, x, y, z)?;
    let accepted = runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .apply_breath(&spec, element, ticks);
    Some(accepted)
}

/// Register (or overwrite) a creature's multi-part layout under `id`.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_colossal_register_hitbox(id: &str, hitbox: MultiPartHitbox) {
    live_colossal_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .hitboxes
        .insert(id.to_string(), hitbox);
}

/// Remove a registered layout; `true` when it existed.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_colossal_unregister_hitbox(id: &str) -> bool {
    live_colossal_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .hitboxes
        .remove(id)
        .is_some()
}

/// Ray hit-test the registered hitbox `id` evaluated at `origin`
/// with `yaw_rad`/`pitch_rad`/`stage_scale` — nearest part struck
/// plus its resolved damage multiplier (`Head` 1.25 vs `Torso` 0.9
/// by default). `None` for unknown ids and clean misses alike.
#[allow(clippy::too_many_arguments)]
#[cfg(feature = "mod-suite")]
pub(crate) fn live_colossal_hit_test(
    id: &str,
    origin: [f64; 3],
    yaw_rad: f32,
    pitch_rad: f32,
    stage_scale: f32,
    ray_origin: [f64; 3],
    ray_dir: [f64; 3],
    max_dist: f64,
) -> Option<PartHit> {
    let hitbox = live_colossal_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .hitboxes
        .get(id)
        .cloned()?;
    let aabbs = hitbox.evaluate(origin, yaw_rad, pitch_rad, stage_scale);
    hitbox.hit_test(&aabbs, ray_origin, ray_dir, max_dist)
}

/// 1-based growth stage a `GrowthStageCurve` assigns `age_ticks` —
/// the same index a caller feeds back as `stage_scale` through
/// `spec_for_stage` when sizing a hit_test.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_colossal_stage_at(curve: &GrowthStageCurve, age_ticks: u64) -> u8 {
    curve.stage_for_age_ticks(age_ticks)
}

/// Register (or overwrite) a breath profile under `id`.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_breath_register(id: &str, spec: ElementalBreathSpec) {
    live_colossal_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .breaths
        .insert(id.to_string(), spec);
}

/// Evaluate the registered breath `id` from `mouth_origin` along
/// `(yaw_rad, pitch_rad)` against `entities` and the live world
/// (`live_block_probe` answers every terrain cell — bounded by the
/// spec's probe/transform budgets). `None` for unknown ids.
#[cfg(feature = "mod-suite")]
pub(crate) fn live_breath_evaluate(
    id: &str,
    dim: DimId,
    mouth_origin: [f64; 3],
    yaw_rad: f32,
    pitch_rad: f32,
    entities: &[BreathEntity],
) -> Option<BreathOutcome> {
    let spec = live_colossal_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .breaths
        .get(id)
        .cloned()?;
    Some(evaluate_breath_cone(
        mouth_origin,
        yaw_rad,
        pitch_rad,
        &spec,
        entities,
        &mut |pos| live_block_probe(dim, pos),
    ))
}

/// Resolve a `BlockCoord`'s string dimension id back to the engine
/// `DimId` that produced it (via `live_cap_coord`'s encoding), falling
/// back to the `megu:dim_<raw>` custom-dimension spelling.
#[cfg(feature = "mod-suite")]
fn live_dim_for_coord(coord: &BlockCoord) -> Option<DimId> {
    for dim in [DimId::Overworld, DimId::Nether, DimId::End] {
        if live_cap_coord(dim, coord.x, coord.y, coord.z).dim_id == coord.dim_id {
            return Some(dim);
        }
    }
    coord
        .dim_id
        .strip_prefix("megu:dim_")
        .and_then(|raw| raw.parse::<u32>().ok())
        .map(DimId::from_raw)
}

/// Sample the 26 neighbours of a just-placed forge core into a
/// `MultiBlockForgeSpec`: every occupied cell becomes an exact-match
/// expectation, empty cells expect air — later revalidations enforce the
/// same shape the builder placed. The breath element is derived from the
/// core's name (`ice`/`frost`, `lightning`/`storm`, else fire).
#[cfg(feature = "mod-suite")]
fn live_forge_spec_from_world(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    core_name: &str,
) -> MultiBlockForgeSpec {
    let mut cells = Vec::with_capacity(26);
    for dy in -1..=1 {
        for dz in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dy == 0 && dz == 0 {
                    continue;
                }
                let expect = match live_block_probe(dim, [x + dx, y + dy, z + dz]) {
                    Some(probe)
                        if probe.id != "air"
                            && !probe.id.ends_with(":air")
                            && !probe.id.ends_with("_air") =>
                    {
                        ForgeCellExpect::Block(probe.id)
                    }
                    _ => ForgeCellExpect::Air,
                };
                cells.push(ForgePatternCell {
                    offset: [dx, dy, dz],
                    expect,
                });
            }
        }
    }
    let element = if core_name.contains("ice") || core_name.contains("frost") {
        ElementKind::Ice
    } else if core_name.contains("lightning") || core_name.contains("storm") {
        ElementKind::Lightning
    } else {
        ElementKind::Fire
    };
    MultiBlockForgeSpec {
        cells,
        heat_elements: vec![element],
        heat_capacity: 1000.0,
        heat_per_breath_tick: 4.0,
        idle_heat_decay_per_tick: 0.5,
        recipes: Vec::new(),
    }
}

/// Block-event wiring for the mod forge surface, called from
/// `live_block_changed` on every world write:
/// * a write into a registered forge's core cell drops the endpoint,
/// * placing a `*_forge_core` mod block registers a forge whose shell
///   pattern is sampled from the just-built structure,
/// * every write revalidates registered forges whose 3x3x3 shell it
///   touches — bounded by the endpoint count, not the world size.
#[cfg(feature = "mod-suite")]
fn live_mod_forge_on_block_set(dim: DimId, x: i32, y: i32, z: i32, old: u32, st: u32) {
    if !LIVE_MOD_BLOCK_HOOKS_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    if old == st {
        return;
    }
    let coord = live_cap_coord(dim, x, y, z);
    if live_colossal_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .forges
        .contains_key(&coord)
    {
        let _ = live_forge_unregister(dim, x, y, z);
    }
    if let Some(name) = live_mod_name_for_state(st) {
        if name.ends_with("forge_core") {
            let _ = live_forge_register(
                dim,
                x,
                y,
                z,
                live_forge_spec_from_world(dim, x, y, z, &name),
            );
        }
    }
    live_revalidate_forges(|coord| {
        (coord.x - x).abs() <= 2 && (coord.y - y).abs() <= 2 && (coord.z - z).abs() <= 2
    });
    // Generic mod surface: JAR-declared blocks whose ids carry capability
    // vocabulary register bus endpoints, and `*cooking_pot` blocks arm or
    // retire live pots (heat re-evaluated from the blocks underneath).
    live_cap_sync_generic_endpoint(dim, x, y, z, st);
    let was_pot = live_mod_cooking_pot_name(old);
    let is_pot = live_mod_cooking_pot_name(st);
    if was_pot
        || is_pot
        || live_mod_cooking_pot_name(block_at_dim(dim, x, y + 1, z))
    {
        live_mod_sync_cooking_pots(dim, x, y, z, was_pot, is_pot);
    }
}

/// `true` when the state id names a `*cooking_pot` workstation — the
/// generic convention every culinary mod's pot block shares, matched on
/// the block path like `forge_core` above, never on a mod id.
#[cfg(feature = "mod-suite")]
fn live_mod_cooking_pot_name(st: u32) -> bool {
    live_mod_block_name_of(st).ends_with("cooking_pot")
}

/// Keep live cooking pots in step with one block write: a placed
/// `*cooking_pot` arms a fresh [`CookingPotState`] heated by whatever
/// sits beneath it, a broken/replaced pot retires its scheduler entry and
/// bus endpoint, a same-block state flip only re-evaluates heat, and a
/// write directly under a pot re-checks that pot's heat source. All pot
/// mutations funnel through [`LiveModSuite::set_cooking_pot`] so the
/// deadline scheduler and shared bus endpoint stay canonical.
#[cfg(feature = "mod-suite")]
fn live_mod_sync_cooking_pots(
    dim: DimId,
    x: i32,
    y: i32,
    z: i32,
    was_pot: bool,
    is_pot: bool,
) {
    let tick = TICK_IDX.load(Ordering::Relaxed);
    // A pot one cell above heats from the written block.
    let above_key = (dim, x, y + 1, z);
    let above_is_pot = live_mod_cooking_pot_name(block_at_dim(dim, x, y + 1, z));
    let (pot_set, pot_remove, above_set) = {
        let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
        if !suite.active {
            return;
        }
        let heat_below = |px: i32, py: i32, pz: i32| {
            let below = live_mod_block_name_of(block_at_dim(dim, px, py - 1, pz));
            let below2 = live_mod_block_name_of(block_at_dim(dim, px, py - 2, pz));
            is_heated(&below, Some(&below2), &suite.culinary.tags)
        };
        let key = (dim, x, y, z);
        let pot_set = if is_pot {
            let heated = heat_below(x, y, z);
            match suite.cooking_pots.get(&key) {
                Some(adapter) => {
                    let guard = adapter.lock().unwrap_or_else(|e| e.into_inner());
                    let mut pot = guard.pot().clone();
                    (pot.heated != heated).then(|| {
                        pot.heated = heated;
                        pot
                    })
                }
                None => {
                    let mut pot = CookingPotState::new();
                    pot.heated = heated;
                    Some(pot)
                }
            }
        } else {
            None
        };
        let pot_remove = !is_pot && was_pot && suite.cooking_pots.contains_key(&key);
        let above_set = if above_is_pot && suite.cooking_pots.contains_key(&above_key) {
            let heated = heat_below(x, y + 1, z);
            suite.cooking_pots.get(&above_key).and_then(|adapter| {
                let guard = adapter.lock().unwrap_or_else(|e| e.into_inner());
                let mut pot = guard.pot().clone();
                (pot.heated != heated).then(|| {
                    pot.heated = heated;
                    pot
                })
            })
        } else {
            None
        };
        (pot_set, pot_remove, above_set)
    };
    if let Some(pot) = pot_set {
        live_mod_set_cooking_pot(dim.raw(), x, y, z, pot, tick);
    } else if pot_remove {
        live_mod_remove_cooking_pot(dim.raw(), x, y, z);
    }
    if let Some(pot) = above_set {
        live_mod_set_cooking_pot(dim.raw(), x, y + 1, z, pot, tick);
    }
}

/// Cold→warm transition handler wired from `Region::refresh_hot`. Chunks
/// leaving the warm set get a cold-since stamp plus headless bookkeeping
/// for their Create-held cells; chunks re-entering get bounded O(1)
/// catch-up applied to every deferred simulation (furnaces, crops,
/// headless endpoints) so unloaded time lands exactly once — the same
/// `MEGU_LAZY_CATCHUP` fail-closed gate as every lazy surface.
#[cfg(feature = "mod-suite")]
fn live_catchup_on_region_change(
    left_warm: &HashSet<(i32, i32)>,
    returned_warm: &HashSet<(i32, i32)>,
    now_tick: u64,
) {
    if !live_mod_lazy_catchup_enabled() || (left_warm.is_empty() && returned_warm.is_empty()) {
        return;
    }
    live_stamp_cold_chunks(left_warm, now_tick);
    for &(cx, cz) in returned_warm {
        let Some(start) = live_lazy_catchup_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cold_since
            .remove(&(cx, cz))
        else {
            continue;
        };
        let delta = now_tick.saturating_sub(start);
        if delta == 0 {
            continue;
        }
        live_catchup_furnaces(cx, cz, delta);
        live_catchup_crops(cx, cz, delta);
        live_settle_headless_chunk(cx, cz, delta);
        // The forge shell may have changed while no live tick saw it.
        live_revalidate_forges(|coord| {
            coord.x.div_euclid(16) == cx && coord.z.div_euclid(16) == cz
        });
    }
}

/// Stamp chunks leaving the warm set and snapshot their Create-held cells.
#[cfg(feature = "mod-suite")]
fn live_stamp_cold_chunks(left_warm: &HashSet<(i32, i32)>, now_tick: u64) {
    if left_warm.is_empty() {
        return;
    }
    let mut cold = live_lazy_catchup_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for &chunk in left_warm {
        cold.cold_since.entry(chunk).or_insert(now_tick);
    }
    // Create depots/basins inside the leaving chunks get a headless
    // endpoint record so their buffered throughput survives the unload.
    if let Some(nodes) = live_create_with(|rt| {
        rt.held
            .iter()
            .filter(|(pos, _)| left_warm.contains(&(pos.x.div_euclid(16), pos.z.div_euclid(16))))
            .map(|(pos, held)| HeadlessFactoryNode {
                node_id: pack_machine_key(pos.dim, pos.x, pos.y, pos.z),
                dim_id: pos.dim as u32,
                cx: pos.x.div_euclid(16),
                cz: pos.z.div_euclid(16),
                rate_per_tick_milli: MILLI_PER_ITEM as u32,
                input_buffer: held.items.len() as u32,
                output_buffer: 0,
                max_buffer: 16,
                carry_milli: 0,
            })
            .collect::<Vec<_>>()
    }) {
        for node in nodes {
            let chunk = (node.cx, node.cz);
            if live_mod_headless_factory_register(node) {
                cold.factory_chunks.insert(node.node_id, chunk);
            }
        }
    }
}

/// Recover cook/burn time skipped by `furnace_tick` in cold chunks.
/// Like live smelting, the output must be empty or match the recipe.
#[cfg(feature = "mod-suite")]
fn live_catchup_furnaces(cx: i32, cz: i32, delta: u64) {
    let mut store = unified_block_entities().lock().unwrap_or_else(|e| e.into_inner());
    for (&(_, x, _, z), entity) in store.iter_mut() {
        let BlockEntity::Furnace(entry) = entity else {
            continue;
        };
        let furnace = &mut entry.furnace;
        if x.div_euclid(16) != cx || z.div_euclid(16) != cz {
            continue;
        }
        let Some((out_item, xp_each)) = smelt_out(furnace.input.0) else {
            continue;
        };
        if furnace.output.1 > 0 && furnace.output.0 != out_item {
            continue;
        }
        let report = live_mod_lazy_catchup_furnace(
            &FurnaceCatchUpState {
                input_count: u32::from(furnace.input.1),
                fuel_count: u32::from(furnace.fuel.1),
                fuel_burn_ticks_each: fuel_ticks(furnace.fuel.0).max(0) as u32,
                current_burn_remaining: furnace.burn_left.max(0) as u32,
                cook_progress: furnace.progress.max(0) as u32,
                cook_time_total: server_ticks(200) as u32,
                output_count: u32::from(furnace.output.1),
                output_max_stack: stack_max_of(&furnace.output).max(0) as u32,
            },
            delta,
        );
        if report.items_smelted > 0 {
            furnace.output = (
                out_item,
                report.state.output_count.min(u8::MAX as u32) as u8,
                furnace.output.2.clone(),
            );
            furnace.xp += xp_each as f32 * report.items_smelted as f32;
        }
        furnace.input.1 = report.state.input_count.min(u8::MAX as u32) as u8;
        furnace.fuel.1 = report.state.fuel_count.min(u8::MAX as u32) as u8;
        furnace.burn_left = report.state.current_burn_remaining as i32;
        furnace.progress = report.state.cook_progress as i32;
        if report.items_smelted > 0 || report.fuel_consumed > 0 {
            furnace.dirty = true;
        }
    }
}

/// Settle missed random-growth chances deterministically per position.
#[cfg(feature = "mod-suite")]
fn live_catchup_crops(cx: i32, cz: i32, delta: u64) {
    let mut map = crops().lock().unwrap_or_else(|e| e.into_inner());
    let mut grown_cells = Vec::new();
    for (pos, age) in map.iter_mut() {
        let (_, x, y, z) = *pos;
        if x.div_euclid(16) != cx || z.div_euclid(16) != cz {
            continue;
        }
        let seed = ((x as i64).wrapping_mul(31) ^ (z as i64).wrapping_mul(37) ^ (y as i64)) as u64;
        let grown = live_mod_lazy_catchup_growth(
            *age,
            7,
            3.0 / 4096.0, // Vanilla CropBlock random-tick base probability
            delta,
            seed,
        );
        if grown > *age {
            *age = grown;
            grown_cells.push((pos.0, x, y, z, 4278 + grown as u32));
        }
    }
    drop(map);
    for (dim, x, y, z, state) in grown_cells {
        set_block_dim(dim, x, y, z, state);
        note_block_update_dim(dim, x, y, z, state);
    }
}

/// Settle buffered throughput once, then return the chunk to live ticking.
#[cfg(feature = "mod-suite")]
fn live_settle_headless_chunk(cx: i32, cz: i32, delta: u64) {
    let mut settled_cycles = 0u64;
    {
        let mut cold = live_lazy_catchup_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ids: Vec<u64> = cold
            .factory_chunks
            .iter()
            .filter(|(_, chunk)| **chunk == (cx, cz))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            cold.factory_chunks.remove(&id);
            let node = cold.factories.get(id).copied();
            if live_mod_headless_factory_remove(id) {
                if let Some(node) = node {
                    let ticks_per_cycle =
                        (MILLI_PER_ITEM / u64::from(node.rate_per_tick_milli).max(1)).max(1);
                    let report = live_mod_lazy_catchup_machine(
                        &MachineCatchUpState {
                            input_count: node.input_buffer,
                            energy: 0,
                            energy_per_cycle: 0,
                            ticks_per_cycle,
                            cycle_progress: (node.carry_milli * ticks_per_cycle) / MILLI_PER_ITEM,
                            output_count: node.output_buffer,
                            output_space: node.max_buffer.saturating_sub(node.output_buffer),
                        },
                        delta,
                    );
                    settled_cycles += report.cycles_completed;
                }
            }
        }
    }
    if settled_cycles > 0 {
        eprintln!(
            "[live-mods] lazy catch-up: chunk ({cx},{cz}) settled \
                 {settled_cycles} headless cycles over {delta}t"
        );
    }
}

/// Melee ray against the registered multi-part layout of `m`: returns
/// the struck part's damage multiplier, `1.0` when the mob has no
/// registered layout or the ray misses every part. Wired into the `0x16`
/// attack handler's mob branch.
#[cfg(feature = "mod-suite")]
fn live_colossal_attack_scale(
    ray_origin: [f64; 3],
    ray_dir: [f64; 3],
    max_dist: f64,
    m: &Mob,
) -> f32 {
    if !etype_is(m.etype, "ender_dragon") {
        return 1.0;
    }
    let curve = GrowthStageCurve::default();
    // Dragons in this world are always fully grown — the curve's final
    // stage anchor is the adult hitbox scale.
    let stage = live_colossal_stage_at(&curve, u64::MAX);
    let stage_scale = curve.spec_for_stage(stage).hitbox_scale;
    let (x, y, z, yaw, pitch) = *m.pos.lock().unwrap_or_else(|e| e.into_inner());
    live_colossal_hit_test(
        LIVE_ENDER_DRAGON_ID,
        [x, y, z],
        yaw.to_radians(),
        pitch.to_radians(),
        stage_scale,
        ray_origin,
        ray_dir,
        max_dist,
    )
    .map(|hit| hit.damage_multiplier)
    .unwrap_or(1.0)
}

#[cfg(feature = "mod-suite")]
fn live_breath_distance_sq([x, y, z]: [f64; 3], origin: [f64; 3]) -> f64 {
    (x - origin[0]).powi(2) + (y - origin[1]).powi(2) + (z - origin[2]).powi(2)
}

/// Dragon fireball impact -> registered-forge heating, wired from
/// `live_dragon_breath`: the registered fire-breath cone is evaluated
/// over the world at the impact point (nearby mobs are offered as cone
/// candidates) and every forge inside the swept range gains fire-heat —
/// the Ice & Fire style "dragon breath powers forges" loop.
#[cfg(feature = "mod-suite")]
fn live_dragon_breath_mods(dim: DimId, pos: [f64; 3]) {
    let entities: Vec<BreathEntity> = mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|m| m.dim == dim)
        .filter_map(|m| {
            let (x, y, z, _, _) = *m.pos.lock().unwrap_or_else(|e| e.into_inner());
            (live_breath_distance_sq([x, y, z], pos) <= 20.0 * 20.0).then_some(BreathEntity {
                entity_id: m.eid as u64,
                center: [x, y, z],
                half_extents: [0.5, 0.9, 0.5],
                conductive: false,
            })
        })
        .take(32)
        .collect();
    // The fireball plunges — the cone is aimed straight down at the
    // impact cell.
    let Some(outcome) = live_breath_evaluate(
        LIVE_ENDER_DRAGON_ID,
        dim,
        pos,
        0.0,
        -std::f32::consts::FRAC_PI_2,
        &entities,
    ) else {
        return;
    };
    let mut range = 16.0f64;
    for transform in &outcome.block_transforms {
        range = range.max(live_breath_distance_sq(transform.pos.map(f64::from), pos).sqrt());
    }
    for coord in live_forge_cores(|coord| {
        let center = [coord.x, coord.y, coord.z].map(|axis| f64::from(axis) + 0.5);
        live_breath_distance_sq(center, pos) <= range * range
    }) {
        if let Some(near_dim) = live_dim_for_coord(&coord) {
            if live_forge_entry(near_dim, coord.x, coord.y, coord.z).is_none() {
                continue;
            }
            let _ =
                live_forge_apply_breath(near_dim, coord.x, coord.y, coord.z, ElementKind::Fire, 40);
        }
    }
}

// Default-build stubs for the live_opt_wire surface: same names, no-op
// bodies, generic parameters where the real signature names a mod-suite
// type — matching the file's flat-stub convention.

/// Zeroed snapshot counterpart of the mod-suite stats struct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) struct LiveAutoOptimizerStats;

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_mod_auto_optimizer_stats() -> LiveAutoOptimizerStats {
    LiveAutoOptimizerStats
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_mod_bulk_record_set_block(
    _dim: DimId,
    _x: i32,
    _y: i32,
    _z: i32,
    _old_state: u32,
    _new_state: u32,
) {
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_mod_bulk_record_set_block_unlit(
    _dim: DimId,
    _x: i32,
    _y: i32,
    _z: i32,
    _old_state: u32,
    _new_state: u32,
) {
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_mod_bulk_drain<T>() -> Vec<T> {
    Vec::new()
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_mod_lazy_catchup_enabled() -> bool {
    false
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_mod_lazy_catchup_set_enabled(_enabled: bool) {}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_mod_lazy_catchup_furnace<S, R>(_state: &S, _delta_ticks: u64) -> Option<R> {
    None
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_mod_lazy_catchup_growth(
    current_stage: u8,
    _max_stage: u8,
    _random_tick_prob_per_tick: f64,
    _delta_ticks: u64,
    _seed: u64,
) -> u8 {
    current_stage
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_mod_lazy_catchup_machine<S, R>(_state: &S, _delta_ticks: u64) -> Option<R> {
    None
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_mod_headless_factory_register<N>(_node: N) -> bool {
    false
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_mod_headless_factory_remove(_node_id: u64) -> bool {
    false
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_mod_headless_factory_len() -> usize {
    0
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_mod_headless_factory_step(_ticks: u64) -> u64 {
    0
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_forge_register<S>(_dim: DimId, _x: i32, _y: i32, _z: i32, _spec: S) -> bool {
    false
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_forge_unregister(_dim: DimId, _x: i32, _y: i32, _z: i32) -> bool {
    false
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_forge_revalidate(_dim: DimId, _x: i32, _y: i32, _z: i32) -> Option<bool> {
    None
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_forge_tick<T>(_dim: DimId, _x: i32, _y: i32, _z: i32) -> Option<T> {
    None
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_forge_apply_breath<E>(
    _dim: DimId,
    _x: i32,
    _y: i32,
    _z: i32,
    _element: E,
    _ticks: u32,
) -> Option<bool> {
    None
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_colossal_register_hitbox<H>(_id: &str, _hitbox: H) {}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_colossal_unregister_hitbox(_id: &str) -> bool {
    false
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_colossal_hit_test<H>(
    _id: &str,
    _origin: [f64; 3],
    _yaw_rad: f32,
    _pitch_rad: f32,
    _stage_scale: f32,
    _ray_origin: [f64; 3],
    _ray_dir: [f64; 3],
    _max_dist: f64,
) -> Option<H> {
    None
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_colossal_stage_at<C>(_curve: &C, _age_ticks: u64) -> u8 {
    1
}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_breath_register<S>(_id: &str, _spec: S) {}

#[inline(always)]
#[cfg(not(feature = "mod-suite"))]
pub(crate) fn live_breath_evaluate<O, E>(
    _id: &str,
    _dim: DimId,
    _mouth_origin: [f64; 3],
    _yaw_rad: f32,
    _pitch_rad: f32,
    _entities: &[E],
) -> Option<O> {
    None
}
/// Stub counterpart of `live_mod_forge_on_block_set`: the generic no-op
/// surface is exercised identically so a default build cannot silently
/// diverge — only the register attempt is gated on a state id no real
/// block reaches, keeping the inert registry empty.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_mod_forge_on_block_set(dim: DimId, x: i32, y: i32, z: i32, _old: u32, st: u32) {
    let _ = live_forge_unregister(dim, x, y, z);
    let _ = live_forge_revalidate(dim, x, y, z);
    if st == u32::MAX {
        let _ = live_forge_register::<u8>(dim, x, y, z, 0u8);
    }
}

/// Stub counterpart of `live_catchup_on_region_change`: same gate, same
/// no-op surface — `MEGU_LAZY_CATCHUP` still governs and the generic
/// stubs return their empty values.
#[cfg(not(feature = "mod-suite"))]
fn live_catchup_on_region_change(
    _left_warm: &HashSet<(i32, i32)>,
    _returned_warm: &HashSet<(i32, i32)>,
    _now_tick: u64,
) {
    if !live_mod_lazy_catchup_enabled() {
        return;
    }
    let _ = live_mod_lazy_catchup_furnace::<u8, u8>(&0u8, _now_tick);
    let _ = live_mod_lazy_catchup_growth(0, 0, 0.0, _now_tick, 0);
    let _ = live_mod_lazy_catchup_machine::<u8, u8>(&0u8, _now_tick);
    let _ = live_mod_headless_factory_register::<u8>(0u8);
    let _ = live_mod_headless_factory_remove(0);
}

/// Stub counterpart of `live_colossal_attack_scale`: `1.0` always — no
/// registered layouts exist without `mod-suite`.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_colossal_attack_scale(
    ray_origin: [f64; 3],
    ray_dir: [f64; 3],
    max_dist: f64,
    _m: &Mob,
) -> f32 {
    let _ = live_colossal_stage_at(&(), 0);
    let _ =
        live_colossal_hit_test::<u8>("", ray_origin, 0.0, 0.0, 1.0, ray_origin, ray_dir, max_dist);
    1.0
}

/// Stub counterpart of `live_dragon_breath_mods`: no registered breath
/// profiles or forges exist without `mod-suite`.
#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_dragon_breath_mods(dim: DimId, pos: [f64; 3]) {
    let _: Option<u8> = live_breath_evaluate::<u8, u8>("", dim, pos, 0.0, 0.0, &[]);
    let _ = live_forge_apply_breath::<u8>(dim, 0, 0, 0, 0u8, 0);
}

#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_create_on_block_set(_dim: DimId, _x: i32, _y: i32, _z: i32, _old: u32, _st: u32) {}

#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_create_tick() {}

#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_create_sync_on_join(_s: &mut TcpStream) {}

#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_create_serialize() -> Option<Vec<u8>> {
    None
}

#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_create_load_sidecar(_dir: &std::path::Path) -> Result<(), &'static str> {
    Ok(())
}
