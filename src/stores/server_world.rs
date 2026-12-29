// SPDX-License-Identifier: LGPL-3.0-or-later
// Single owned server world/runtime root (`ServerWorld`).
//
// Consolidates every server domain store root and runtime state table into ONE
// owned struct with ONE process `OnceLock<ServerWorld>`. Every store keeps its
// own independent `Mutex` / `RwLock` / sharded lock, preserving exact lock-order
// independence while enabling:
//   1. Exhaustive compile-time world-reload clearing (`let Self { .. } = self;`),
//      making it a compile error to add a store without deciding its reload lifecycle.
//   2. Pure `ServerWorld::new()` isolated construction (foundation for integrated
//      singleplayer and multi-world parallel test execution).
//   3. Zero global `OnceLock` proliferation across gameplay/entity/protocol files.

use super::*;

pub(crate) struct ServerWorld {
    // ---- Core domain roots -------------------------------------------------
    pub(crate) stores: ServerStoresRoot,
    #[cfg(feature = "mod-suite")]
    pub(crate) mod_suite: ModSuiteStoresRoot,
    pub(crate) command_world: CommandWorldStore,
    pub(crate) world_runtime: Mutex<WorldRuntimeStore>,
    pub(crate) entity_sides: Mutex<EntitySideStore>,
    pub(crate) player_sessions: Mutex<PlayerSessionStore>,
    pub(crate) block_entities: Mutex<BlockEntityStore>,
    pub(crate) derived_chunk_caches: DerivedChunkCaches,
    pub(crate) anvil_imports: AnvilImportStore,
    pub(crate) datapack_reloads: DatapackReloadStore,
    pub(crate) server_admin: ServerAdminStore,
    pub(crate) server_diagnostics: ServerDiagnosticsStore,
    pub(crate) chest_loot: chest_loot::ChestLootStoresRoot,
    pub(crate) effects: effects::EffectsStoresRoot,
    pub(crate) equine: EquineStores,
    pub(crate) raid: RaidStores,
    pub(crate) villager: VillagerStores,

    // ---- Chunk/section derived stores (lazy init preserves current_gen_seq) -
    pub(crate) op_bands: OnceLock<BandStore>,
    pub(crate) section_store: OnceLock<SectionStore>,
    pub(crate) published_emitters: OnceLock<PublishedEmittersStore>,
    pub(crate) map_chunk_cache: OnceLock<MapChunkCacheShards>,
    pub(crate) portal_states: OnceLock<PortalStates>,
    pub(crate) quiescent_random_cache: QuiescentRandomTickCache,

    // ---- Consolidated leaf runtime mutexes ---------------------------------
    pub(crate) player_fall_states: Mutex<HashMap<i32, landing::PlayerFallState>>,
    pub(crate) anvil_player_names: Mutex<HashMap<[u8; 16], String>>,
    pub(crate) anvil_pending_advancements: Mutex<Vec<([u8; 16], megu_core::json::JsonValue)>>,
    #[cfg(feature = "mod-suite")]
    pub(crate) wasm_tier2: Mutex<Option<wasm_host_bridge::Tier2Runtime>>,
    #[cfg(feature = "mod-suite")]
    pub(crate) blast_engine: Mutex<mod_offload::explosion_batch::ExplosionBatch>,
    #[cfg(not(feature = "mod-suite"))]
    pub(crate) blast_engine: Mutex<LocalBlastCache>,
    pub(crate) tick_stage_ns: Mutex<Vec<(&'static str, u64)>>,
    pub(crate) live_tui: OnceLock<Arc<Mutex<ServerTuiState>>>,

    // ---- Lazy env/disk/hardware-initialized runtime cells ------------------
    pub(crate) block_tags: OnceLock<Mutex<HashMap<String, Vec<String>>>>,
    pub(crate) item_tags: OnceLock<Mutex<HashMap<String, Vec<String>>>>,
    pub(crate) survival_mods: OnceLock<Mutex<SurvivalModRegistry>>,
    pub(crate) live_claims: OnceLock<Mutex<LiveClaims>>,
    #[cfg(feature = "create-offload")]
    pub(crate) mod_offload_bridge: OnceLock<Mutex<ModOffloadBridge>>,
    #[cfg(feature = "mod-suite")]
    pub(crate) lazy_catchup: OnceLock<Mutex<LiveLazyCatchUpState>>,
    #[cfg(feature = "mod-suite")]
    pub(crate) server_math_opt: OnceLock<Mutex<ServerMathOptRuntime>>,
    pub(crate) hidden_extra: OnceLock<Mutex<HashSet<u32>>>,
    pub(crate) plugins: OnceLock<Mutex<Vec<Box<dyn Plugin>>>>,
    pub(crate) restart_controller: OnceLock<Mutex<RestartCountdownController>>,
    pub(crate) server_lifecycle: OnceLock<Mutex<ServerLifecycleController>>,
}

impl ServerWorld {
    /// Construct a fresh, isolated `ServerWorld` without performing disk I/O
    /// or reading process environment variables.
    pub(crate) fn new() -> Self {
        Self {
            stores: ServerStoresRoot::new(),
            #[cfg(feature = "mod-suite")]
            mod_suite: ModSuiteStoresRoot::new(),
            command_world: CommandWorldStore::default(),
            world_runtime: Mutex::new(WorldRuntimeStore::default()),
            entity_sides: Mutex::new(EntitySideStore::default()),
            player_sessions: Mutex::new(PlayerSessionStore::default()),
            block_entities: Mutex::new(BlockEntityStore::new()),
            derived_chunk_caches: DerivedChunkCaches::default(),
            anvil_imports: AnvilImportStore::default(),
            datapack_reloads: DatapackReloadStore::default(),
            server_admin: ServerAdminStore::default(),
            server_diagnostics: ServerDiagnosticsStore::default(),
            chest_loot: chest_loot::ChestLootStoresRoot::default(),
            effects: effects::EffectsStoresRoot::default(),
            equine: EquineStores {
                foals: OnceLock::new(),
            },
            raid: RaidStores::default(),
            villager: VillagerStores::default(),
            op_bands: OnceLock::new(),
            section_store: OnceLock::new(),
            published_emitters: OnceLock::new(),
            map_chunk_cache: OnceLock::new(),
            portal_states: OnceLock::new(),
            quiescent_random_cache: Mutex::new(None),
            player_fall_states: Mutex::new(HashMap::new()),
            anvil_player_names: Mutex::new(HashMap::new()),
            anvil_pending_advancements: Mutex::new(Vec::new()),
            #[cfg(feature = "mod-suite")]
            wasm_tier2: Mutex::new(None),
            #[cfg(feature = "mod-suite")]
            blast_engine: Mutex::new(mod_offload::explosion_batch::ExplosionBatch::new()),
            #[cfg(not(feature = "mod-suite"))]
            blast_engine: Mutex::new(LocalBlastCache::default()),
            tick_stage_ns: Mutex::new(Vec::new()),
            live_tui: OnceLock::new(),
            block_tags: OnceLock::new(),
            item_tags: OnceLock::new(),
            survival_mods: OnceLock::new(),
            live_claims: OnceLock::new(),
            #[cfg(feature = "create-offload")]
            mod_offload_bridge: OnceLock::new(),
            #[cfg(feature = "mod-suite")]
            lazy_catchup: OnceLock::new(),
            #[cfg(feature = "mod-suite")]
            server_math_opt: OnceLock::new(),
            hidden_extra: OnceLock::new(),
            plugins: OnceLock::new(),
            restart_controller: OnceLock::new(),
            server_lifecycle: OnceLock::new(),
        }
    }

    /// Exhaustively clear every world-scoped in-memory store for a world
    /// load/reload. Destructuring `Self` makes adding a new store without an
    /// explicit reload-lifecycle decision a compile error.
    pub(crate) fn clear_world_state(&self) {
        let Self {
            stores,
            #[cfg(feature = "mod-suite")]
                mod_suite: _,
            command_world,
            world_runtime,
            entity_sides,
            player_sessions,
            block_entities,
            derived_chunk_caches: _, // cleared under `world().clear_for_world_load`
            anvil_imports,
            datapack_reloads: _, // datapack metadata persists across world loads
            server_admin: _,     // ops/bans/whitelist are server-wide
            server_diagnostics: _,
            chest_loot: _,       // datapack loot tables are pack-scoped
            effects: _,          // dynamic effect registry is process-scoped
            equine,
            raid,
            villager,
            op_bands: _,         // cleared by `clear_derived_chunk_caches`
            section_store: _,    // cleared by `clear_derived_chunk_caches`
            published_emitters: _,
            map_chunk_cache: _,
            portal_states: _,    // immutable once resolved from block registry
            quiescent_random_cache,
            player_fall_states,
            anvil_player_names,
            anvil_pending_advancements,
            #[cfg(feature = "mod-suite")]
                wasm_tier2: _,
            blast_engine: _,
            tick_stage_ns: _,
            live_tui: _,
            block_tags: _,
            item_tags: _,
            survival_mods: _,
            live_claims: _,
            #[cfg(feature = "create-offload")]
                mod_offload_bridge: _,
            #[cfg(feature = "mod-suite")]
                lazy_catchup: _,
            #[cfg(feature = "mod-suite")]
                server_math_opt: _,
            hidden_extra: _,
            plugins: _,
            restart_controller: _,
            server_lifecycle: _,
        } = self;

        entity_sides.lock_unpoison().clear_all();
        player_sessions.lock_unpoison().clear_all();
        command_world.clear_all();
        villager.clear_all();
        raid.clear_all();
        if let Some(foals) = equine.foals.get() {
            foals.lock_unpoison().clear();
        }
        block_entities.lock_unpoison().clear();
        anvil_imports.clear_all();
        world_runtime.lock_unpoison().clear_all();
        *stores.generated_content.lock_unpoison() = generated_content::Content::default();
        *stores.end_dragon_fight_slot.lock_unpoison() = None;
        *quiescent_random_cache.lock_unpoison() = None;
        player_fall_states.lock_unpoison().clear();
        anvil_player_names.lock_unpoison().clear();
        anvil_pending_advancements.lock_unpoison().clear();
    }
}

/// The single process-wide [`ServerWorld`] root.
pub(crate) fn server_world() -> &'static ServerWorld {
    static SERVER_WORLD: OnceLock<ServerWorld> = OnceLock::new();
    SERVER_WORLD.get_or_init(ServerWorld::new)
}

#[cfg(test)]
mod server_world_tests {
    use super::*;

    #[test]
    fn isolated_server_world_constructs_and_clears_world_state() {
        let w = ServerWorld::new();
        w.anvil_player_names
            .lock_unpoison()
            .insert([1u8; 16], "Steve".to_string());
        w.player_fall_states
            .lock_unpoison()
            .insert(7, landing::PlayerFallState::default());
        w.clear_world_state();
        assert!(w.anvil_player_names.lock_unpoison().is_empty());
        assert!(w.player_fall_states.lock_unpoison().is_empty());
    }
}
