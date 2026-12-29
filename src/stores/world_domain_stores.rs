// SPDX-License-Identifier: LGPL-3.0-or-later
// Domain-rooted world stores with fine-grained per-field locks and
// compile-time exhaustive `clear_all(&self)` lifecycle transitions.
//
// Replaces 29 scattered `OnceLock<Mutex/RwLock<...>>` statics across
// `main.rs`, `combat_and_health.rs`, `menus_and_items.rs`, and `anvil_io.rs`
// with three cohesive domain roots:
//   - `WorldEntityPools`: all live non-player entity pools & dim/merge indexes
//   - `DerivedChunkCaches`: all derived terrain/light/biome/tick chunk caches
//   - `AnvilImportStore`: all imported Anvil entity/block-entity ledgers
//
// Each field keeps its own `Mutex` / `RwLock`, preserving exact lock
// granularity and zero deadlock risk while guaranteeing via struct
// destructuring that adding a field without wiring `clear_all()` is a compile
// error.
use super::*;
#[derive(Default)]
pub(crate) struct WorldEntityPools {
    pub(crate) falling: Mutex<Vec<Fall>>,
    pub(crate) drops: Mutex<Vec<Drop>>,
    pub(crate) xps: Mutex<Vec<Xp>>,
    pub(crate) arrows: Mutex<Vec<Arrow>>,
    pub(crate) bobbers: Mutex<Vec<Bobber>>,
    pub(crate) pearls: Mutex<Vec<Pearl>>,
    pub(crate) primed: Mutex<Vec<Primed>>,
    pub(crate) mobs: Mutex<MobStore>,
    pub(crate) drop_dims: Mutex<EntityIntMap<DimId>>,
    pub(crate) drop_pending: Mutex<EntityIntSet>,
    pub(crate) drop_cells: Mutex<DropCells>,
    pub(crate) entity_dims: RwLock<EntityIntMap<DimId>>,
}

impl WorldEntityPools {
    pub(crate) fn clear_all(&self) {
        let Self {
            falling,
            drops,
            xps,
            arrows,
            bobbers,
            pearls,
            primed,
            mobs,
            drop_dims,
            drop_pending,
            drop_cells,
            entity_dims,
        } = self;
        falling.lock_unpoison().clear();
        drops.lock_unpoison().clear();
        xps.lock_unpoison().clear();
        arrows.lock_unpoison().clear();
        bobbers.lock_unpoison().clear();
        pearls.lock_unpoison().clear();
        primed.lock_unpoison().clear();
        mobs.lock_unpoison().clear();
        drop_dims.lock_unpoison().clear();
        drop_pending.lock_unpoison().clear();
        drop_cells.lock_unpoison().invalidate();
        entity_dims.write_unpoison().clear();
    }
}

pub(crate) fn world_entities() -> &'static WorldEntityPools {
    static POOLS: OnceLock<WorldEntityPools> = OnceLock::new();
    POOLS.get_or_init(WorldEntityPools::default)
}

#[derive(Default)]
pub(crate) struct DerivedChunkCaches {
    pub(crate) world_surface: Mutex<WorldSurfaceCache>,
    pub(crate) sky_floors: Mutex<SkyFloorsCache>,
    pub(crate) biome_columns: Mutex<BiomeColumnCache>,
    pub(crate) chunk_versions: LockedMap<DimChunkKey, u64>,
    pub(crate) chunk_opacity_versions: LockedMap<DimChunkKey, u64>,
    pub(crate) pending_light_edits: Mutex<PendingLightEdits>,
    pub(crate) live_light: Mutex<LiveLightCache>,
    pub(crate) gen_light: Mutex<GenLightCache>,
    pub(crate) live_light_engines: Mutex<HashMap<DimId, LiveLightEngine>>,
    pub(crate) scheduled_tick_chunks: Mutex<Option<ScheduledChunkCache>>,
}

impl DerivedChunkCaches {
    pub(crate) fn clear_all(&self) {
        let Self {
            world_surface,
            sky_floors,
            biome_columns,
            chunk_versions,
            chunk_opacity_versions,
            pending_light_edits,
            live_light,
            gen_light,
            live_light_engines,
            scheduled_tick_chunks,
        } = self;
        *world_surface.lock_unpoison() = WorldSurfaceCache::default();
        {
            let mut cache = sky_floors.lock_unpoison();
            cache.map.clear();
            cache.order.clear();
        }
        {
            let mut guard = biome_columns.lock_unpoison();
            guard.map.clear();
            guard.order.clear();
        }
        chunk_versions.lock_unpoison().clear();
        chunk_opacity_versions.lock_unpoison().clear();
        pending_light_edits.lock_unpoison().clear();
        *live_light.lock_unpoison() = LiveLightCache::default();
        *gen_light.lock_unpoison() = GenLightCache::default();
        live_light_engines.lock_unpoison().clear();
        *scheduled_tick_chunks.lock_unpoison() = None;
    }
}

pub(crate) fn derived_chunk_caches() -> &'static DerivedChunkCaches {
    static CACHES: OnceLock<DerivedChunkCaches> = OnceLock::new();
    CACHES.get_or_init(DerivedChunkCaches::default)
}

#[derive(Default)]
pub(crate) struct AnvilImportStore {
    pub(crate) block_entities: LockedMap<DimBlockPos, AnvilNbt>,
    pub(crate) entities: LockedMap<AnvilEntityKey, AnvilNbt>,
    pub(crate) entity_chunks: Mutex<HashSet<DimChunkKey>>,
    pub(crate) entity_tombstones: Mutex<HashSet<[u8; 16]>>,
    pub(crate) entity_spawns: Mutex<HashSet<AnvilEntityKey>>,
}

impl AnvilImportStore {
    pub(crate) fn clear_all(&self) {
        let Self {
            block_entities,
            entities,
            entity_chunks,
            entity_tombstones,
            entity_spawns,
        } = self;
        block_entities.lock_unpoison().clear();
        entities.lock_unpoison().clear();
        entity_chunks.lock_unpoison().clear();
        entity_tombstones.lock_unpoison().clear();
        entity_spawns.lock_unpoison().clear();
    }
}

pub(crate) fn anvil_imports() -> &'static AnvilImportStore {
    static IMPORTS: OnceLock<AnvilImportStore> = OnceLock::new();
    IMPORTS.get_or_init(AnvilImportStore::default)
}

/// HashMap wrapper that automatically bumps a monotonic `version` counter on
/// every mutable borrow (`DerefMut` / `replace`), letting read-side caches
/// detect mutations in O(1) without hashing keys on every tick.
#[derive(Clone, Debug)]
pub(crate) struct VersionedMap<K, V> {
    map: HashMap<K, V>,
    version: u64,
}

impl<K, V> Default for VersionedMap<K, V> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
            version: 0,
        }
    }
}

impl<K, V> VersionedMap<K, V> {
    #[inline]
    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    pub(crate) fn replace(&mut self, map: HashMap<K, V>) {
        self.map = map;
        self.version = self.version.wrapping_add(1);
    }
}

impl<K, V> std::ops::Deref for VersionedMap<K, V> {
    type Target = HashMap<K, V>;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

impl<K, V> std::ops::DerefMut for VersionedMap<K, V> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.version = self.version.wrapping_add(1);
        &mut self.map
    }
}

/// Datapack-loaded registries swapped/refreshed across `/reload` and pack
/// discovery. Fine-grained per-field `Mutex`es preserve exact lock granularity
/// while unifying 15 standalone `OnceLock` statics under one domain root.
#[derive(Default)]
pub(crate) struct DatapackReloadStore {
    pub(crate) packs: Mutex<Vec<Datapack>>,
    pub(crate) json_recipes: Mutex<Vec<JsonRecipe>>,
    pub(crate) json_smelts: Mutex<Vec<SmeltRecipe>>,
    pub(crate) recipe_ids: Mutex<std::collections::BTreeSet<String>>,
    pub(crate) loot_tables: Mutex<HashMap<String, Vec<LootPool>>>,
    pub(crate) raw_loot_tables: Mutex<HashMap<String, String>>,
    pub(crate) mob_loot_tables: Mutex<HashMap<i64, Vec<LootPool>>>,
    pub(crate) advancements: Mutex<VersionedMap<String, Advancement>>,
    pub(crate) advancement_extras: Mutex<HashMap<String, AdvancementExtras>>,
    pub(crate) registry: Mutex<DatapackRegistry>,
    pub(crate) custom_recipes: Mutex<Vec<CustomRecipeEntry>>,
    pub(crate) biome_overrides: Mutex<BiomeOverrideMap>,
    pub(crate) place_dispatches: Mutex<Vec<PlaceDispatch>>,
    pub(crate) dynamic_registries: Mutex<DynamicDataRegistries>,
    pub(crate) worldgen_registries: Mutex<DatapackWorldgenRegistries>,
}

pub(crate) fn datapack_reload_store() -> &'static DatapackReloadStore {
    static STORE: OnceLock<DatapackReloadStore> = OnceLock::new();
    STORE.get_or_init(DatapackReloadStore::default)
}

/// Server-wide operator, policy, tick-rate, and multi-world administration
/// stores. Each field keeps its own `Mutex` to preserve lock independence.
pub(crate) struct ServerAdminStore {
    pub(crate) ops: Mutex<OpsRegistry>,
    pub(crate) bans: Mutex<BanRegistry>,
    pub(crate) whitelist: Mutex<WhitelistRegistry>,
    pub(crate) admin_command_log: Mutex<std::collections::VecDeque<String>>,
    pub(crate) mod_commands: Mutex<CustomModCommandRegistry>,
    pub(crate) hub_directory: Mutex<HubServerDirectory>,
    pub(crate) managed_worlds: Mutex<MultiWorldRegistry>,
    pub(crate) managed_world_seeds: Mutex<HashMap<String, u64>>,
    pub(crate) live_server_policy: Mutex<LiveServerPolicy>,
    pub(crate) tick_controller: Mutex<TickController>,
}

impl Default for ServerAdminStore {
    fn default() -> Self {
        Self {
            ops: Mutex::new(OpsRegistry::default()),
            bans: Mutex::new(BanRegistry::default()),
            whitelist: Mutex::new(WhitelistRegistry::default()),
            admin_command_log: Mutex::new(std::collections::VecDeque::new()),
            mod_commands: Mutex::new(CustomModCommandRegistry::default()),
            hub_directory: Mutex::new(HubServerDirectory::new()),
            managed_worlds: Mutex::new(MultiWorldRegistry::new()),
            managed_world_seeds: Mutex::new(HashMap::new()),
            live_server_policy: Mutex::new(LiveServerPolicy::default()),
            tick_controller: Mutex::new(TickController::new()),
        }
    }
}

pub(crate) fn server_admin_store() -> &'static ServerAdminStore {
    static STORE: OnceLock<ServerAdminStore> = OnceLock::new();
    STORE.get_or_init(ServerAdminStore::default)
}

/// Profiling, debug-trace, and LAN-publish session state.
#[derive(Default)]
pub(crate) struct ServerDiagnosticsStore {
    pub(crate) hotspot_profiler: Mutex<ServerHotspotProfiler>,
    pub(crate) debug_session: Mutex<Option<DebugSession>>,
    pub(crate) jfr_session: Mutex<Option<Instant>>,
    pub(crate) perf_session: Mutex<Option<Instant>>,
    pub(crate) publish_state: Mutex<Option<PublishState>>,
    pub(crate) publish_lan_broadcaster: Mutex<Option<PublishLanBroadcaster>>,
}

pub(crate) fn server_diagnostics_store() -> &'static ServerDiagnosticsStore {
    static STORE: OnceLock<ServerDiagnosticsStore> = OnceLock::new();
    STORE.get_or_init(ServerDiagnosticsStore::default)
}

#[cfg(test)]
mod world_domain_stores_tests {
    use super::*;

    #[test]
    fn domain_store_clear_all_resets_every_sub_table() {
        let pools = WorldEntityPools::default();
        pools.drop_dims.lock_unpoison().insert(7, DimId::Nether);
        pools.drop_pending.lock_unpoison().insert(7);
        pools.entity_dims.write_unpoison().insert(8, DimId::End);
        pools.drop_cells.lock_unpoison().len = 12;
        pools.clear_all();
        assert!(pools.drop_dims.lock_unpoison().is_empty());
        assert!(pools.drop_pending.lock_unpoison().is_empty());
        assert!(pools.entity_dims.read_unpoison().is_empty());
        assert_eq!(pools.drop_cells.lock_unpoison().len, usize::MAX);

        let caches = DerivedChunkCaches::default();
        caches
            .chunk_versions
            .lock_unpoison()
            .insert((DimId::Overworld, 1, 2), 99);
        caches
            .chunk_opacity_versions
            .lock_unpoison()
            .insert((DimId::Overworld, 1, 2), 42);
        caches.world_surface.lock_unpoison().put(
            (DimId::Overworld, 1, 2),
            5,
            [64i16; 256],
        );
        caches.clear_all();
        assert!(caches.chunk_versions.lock_unpoison().is_empty());
        assert!(caches.chunk_opacity_versions.lock_unpoison().is_empty());
        assert!(caches.world_surface.lock_unpoison().map.is_empty());

        let imports = AnvilImportStore::default();
        imports
            .entity_chunks
            .lock_unpoison()
            .insert((DimId::Overworld, 0, 0));
        imports.entity_tombstones.lock_unpoison().insert([1u8; 16]);
        imports
            .entity_spawns
            .lock_unpoison()
            .insert((DimId::Overworld, [2u8; 16]));
        imports.clear_all();
        assert!(imports.entity_chunks.lock_unpoison().is_empty());
        assert!(imports.entity_tombstones.lock_unpoison().is_empty());
        assert!(imports.entity_spawns.lock_unpoison().is_empty());
    }

    #[test]
    fn versioned_map_bumps_only_on_mutation() {
        let mut map: VersionedMap<String, i32> = VersionedMap::default();
        assert_eq!(map.version(), 0);
        assert!(map.is_empty());
        assert_eq!(map.get("a"), None);
        assert_eq!(map.version(), 0, "Deref reads must not bump version");
        map.insert("a".to_string(), 1);
        let v1 = map.version();
        assert!(v1 > 0);
        assert_eq!(map.get("a"), Some(&1));
        assert_eq!(map.version(), v1);
        map.replace(HashMap::from([("b".to_string(), 2)]));
        assert!(map.version() > v1);
        assert_eq!(map.get("b"), Some(&2));
    }
}
