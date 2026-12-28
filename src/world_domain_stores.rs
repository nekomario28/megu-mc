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
    world_surface: Mutex<WorldSurfaceCache>,
    sky_floors: Mutex<SkyFloorsCache>,
    biome_columns: Mutex<BiomeColumnCache>,
    chunk_versions: LockedMap<DimChunkKey, u64>,
    chunk_opacity_versions: LockedMap<DimChunkKey, u64>,
    pending_light_edits: Mutex<PendingLightEdits>,
    live_light: Mutex<LiveLightCache>,
    gen_light: Mutex<GenLightCache>,
    live_light_engines: Mutex<HashMap<DimId, LiveLightEngine>>,
    scheduled_tick_chunks: Mutex<Option<ScheduledChunkCache>>,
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
    block_entities: LockedMap<DimBlockPos, AnvilNbt>,
    entities: LockedMap<AnvilEntityKey, AnvilNbt>,
    entity_chunks: Mutex<HashSet<(DimId, i32, i32)>>,
    entity_tombstones: Mutex<HashSet<[u8; 16]>>,
    entity_spawns: Mutex<HashSet<AnvilEntityKey>>,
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
}
