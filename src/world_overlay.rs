// SPDX-License-Identifier: LGPL-3.0-or-later
//! Sharded chunk storage and sealed world block-overlay boundary.
//!
//! `ShardedChunks<V>` provides 64-shard `RwLock` storage keyed by
//! `(DimId, cx, cz)`. `WorldOverlay` wraps the block-edit overlay behind a
//! private field so production code cannot obtain a raw mutable shard guard:
//! every production mutation goes through a named transaction method that
//! enforces the `WORLD -> SECTION_STORE` mirror invariant, Anvil import cache
//! invalidation, chunk residency transitions, and full world-load resets at
//! compile time.

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

use crate::worldgen::DimId;

/// Chunk column key `(dim, cx, cz)` used by sharded chunk stores.
pub(crate) type DimChunkKey = (DimId, i32, i32);

/// One shard of a [`ShardedChunks`]: `(dim, cx, cz)` keys hashed by the seedless
/// `CoordHasher` instead of `RandomState`'s SipHash13.
pub(crate) type ChunkShardMap<V> = megu_core::coords::CoordMap<DimChunkKey, V>;

/// Independent lock domains a `ShardedChunks` spreads its entries across.
pub(crate) const MAP_SHARDS: usize = 64;

/// One cache-line-isolated lock domain of a `ShardedChunks`.
#[repr(align(128))]
struct Shard<T> {
    lock: RwLock<T>,
}

/// Shard index for a chunk key: a multiplicative mix of `(dim, cx, cz)` so
/// adjacent chunks land on different locks.
#[inline]
pub(crate) fn chunk_shard_of(key: &DimChunkKey) -> usize {
    let (dim, cx, cz) = *key;
    let mut h = (cx as u32 as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .rotate_left(31)
        ^ (cz as u32 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ (dim.raw() as u64).wrapping_mul(0x1656_67B1_9E37_79F9);
    h = h.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    h ^= h >> 33;
    (h as usize) & (MAP_SHARDS - 1)
}

/// Read guards over every shard, taken in index order.
pub(crate) struct ShardsRead<'a, V> {
    guards: [RwLockReadGuard<'a, ChunkShardMap<V>>; MAP_SHARDS],
}

impl<V> ShardsRead<'_, V> {
    pub(crate) fn get(&self, key: &DimChunkKey) -> Option<&V> {
        self.guards[chunk_shard_of(key)].get(key)
    }

    pub(crate) fn len(&self) -> usize {
        self.guards.iter().map(|g| g.len()).sum()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&DimChunkKey, &V)> + '_ {
        self.guards.iter().flat_map(|g| g.iter())
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &DimChunkKey> + '_ {
        self.guards.iter().flat_map(|g| g.keys())
    }
}

/// Write guards over every shard, taken in index order.
pub(crate) struct ShardsWrite<'a, V> {
    guards: [RwLockWriteGuard<'a, ChunkShardMap<V>>; MAP_SHARDS],
}

impl<V> ShardsWrite<'_, V> {
    pub(crate) fn entry(
        &mut self,
        key: DimChunkKey,
    ) -> std::collections::hash_map::Entry<'_, DimChunkKey, V> {
        self.guards[chunk_shard_of(&key)].entry(key)
    }

    pub(crate) fn clear(&mut self) {
        for g in self.guards.iter_mut() {
            g.clear();
        }
    }
}

/// A `DimChunkKey`-keyed map whose entries live behind 64 independent
/// `RwLock`s instead of one global `Mutex`.
pub(crate) struct ShardedChunks<V> {
    shards: Box<[Shard<ChunkShardMap<V>>; MAP_SHARDS]>,
}

impl<V> ShardedChunks<V> {
    pub(crate) fn new() -> Self {
        Self {
            shards: Box::new(std::array::from_fn(|_| Shard {
                lock: RwLock::new(ChunkShardMap::default()),
            })),
        }
    }

    /// Shared read guard for the shard that owns `key`.
    pub(crate) fn read(&self, key: &DimChunkKey) -> RwLockReadGuard<'_, ChunkShardMap<V>> {
        self.shards[chunk_shard_of(key)]
            .lock
            .read()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Exclusive write guard for the shard that owns `key`.
    pub(crate) fn write(&self, key: &DimChunkKey) -> RwLockWriteGuard<'_, ChunkShardMap<V>> {
        self.shards[chunk_shard_of(key)]
            .lock
            .write()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Read-lock every shard, in index order, for a consistent whole-map view.
    pub(crate) fn read_all(&self) -> ShardsRead<'_, V> {
        ShardsRead {
            guards: std::array::from_fn(|i| {
                self.shards[i]
                    .lock
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
            }),
        }
    }

    /// Write-lock every shard, in index order, for a whole-map mutation.
    pub(crate) fn write_all(&self) -> ShardsWrite<'_, V> {
        ShardsWrite {
            guards: std::array::from_fn(|i| {
                self.shards[i]
                    .lock
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
            }),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.shards
            .iter()
            .map(|s| s.lock.read().unwrap_or_else(|e| e.into_inner()).len())
            .sum()
    }

    /// `HashMap::get` on one key, cloning the value out under a read lock.
    pub(crate) fn get_cloned(&self, key: &DimChunkKey) -> Option<V>
    where
        V: Clone,
    {
        self.read(key).get(key).cloned()
    }

    pub(crate) fn insert(&self, key: DimChunkKey, value: V) -> Option<V> {
        self.write(&key).insert(key, value)
    }

    pub(crate) fn remove(&self, key: &DimChunkKey) -> Option<V> {
        self.write(key).remove(key)
    }

    /// Every key in the map, under per-shard read locks.
    pub(crate) fn keys(&self) -> Vec<DimChunkKey> {
        let mut out = Vec::new();
        for s in self.shards.iter() {
            out.extend(s.lock.read().unwrap_or_else(|e| e.into_inner()).keys());
        }
        out
    }

    /// An owned copy of the whole map, taken under one consistent read view.
    pub(crate) fn snapshot(&self) -> HashMap<DimChunkKey, V>
    where
        V: Clone,
    {
        let all = self.read_all();
        let mut out = HashMap::with_capacity(all.len());
        out.extend(all.iter().map(|(k, v)| (*k, v.clone())));
        out
    }

    /// Remove every entry, under write locks on every shard.
    pub(crate) fn clear(&self) {
        self.write_all().clear();
    }
}

/// Single authoritative owner of the sharded chunk block-edit overlay.
///
/// The inner `ShardedChunks` field is private to this module: outside
/// `#[cfg(test)]`, callers can only read or invoke an invariant-preserving
/// mutation transaction.
pub(crate) struct WorldOverlay {
    chunks: ShardedChunks<HashMap<u32, u32>>,
}

static WORLD_OVERLAY: OnceLock<WorldOverlay> = OnceLock::new();

pub(crate) fn world() -> &'static WorldOverlay {
    WORLD_OVERLAY.get_or_init(|| WorldOverlay {
        chunks: ShardedChunks::new(),
    })
}

impl WorldOverlay {
    /// Shared read guard for the shard that owns `key`.
    pub(crate) fn read(
        &self,
        key: &DimChunkKey,
    ) -> RwLockReadGuard<'_, ChunkShardMap<HashMap<u32, u32>>> {
        self.chunks.read(key)
    }

    /// Read-lock every shard, in index order, for a consistent whole-map view.
    pub(crate) fn read_all(&self) -> ShardsRead<'_, HashMap<u32, u32>> {
        self.chunks.read_all()
    }

    /// Total number of chunks currently carrying overlay edits.
    pub(crate) fn len(&self) -> usize {
        self.chunks.len()
    }

    /// Clone one chunk's overlay map under a read lock.
    pub(crate) fn get_cloned(&self, key: &DimChunkKey) -> Option<HashMap<u32, u32>> {
        self.chunks.get_cloned(key)
    }

    /// Every chunk key currently present in the overlay.
    pub(crate) fn keys(&self) -> Vec<DimChunkKey> {
        self.chunks.keys()
    }

    /// Owned copy of the whole overlay taken under one consistent read view.
    pub(crate) fn snapshot(&self) -> HashMap<DimChunkKey, HashMap<u32, u32>> {
        self.chunks.snapshot()
    }

    /// Atomically apply one block-state edit and mirror it into `SECTION_STORE`
    /// under the same overlay shard lock (`WORLD -> SECTION_STORE` global lock
    /// order), so no `publish_section` fold can interleave between the overlay
    /// and the published section.
    ///
    /// Returns `None` when `expected` was specified and did not match the
    /// current state; otherwise returns `Some((old_state, was_edited))`.
    pub(crate) fn write_cell_mirrored(
        &self,
        key: DimChunkKey,
        idx: u32,
        pre_state: u32,
        st: u32,
        expected: Option<u32>,
        mirror: impl FnOnce(),
    ) -> Option<(u32, bool)> {
        let dim = key.0;
        let mut w = self.chunks.write(&key);
        let c = w.entry(key).or_default();
        let edited = c.get(&idx).copied();
        let was_edited = edited.is_some() && dim == DimId::Overworld;
        let old = edited.unwrap_or(pre_state);
        if expected.is_some_and(|value| old != value) {
            return None;
        }
        if dim == DimId::Overworld {
            if !was_edited && st == old {
                c.remove(&idx);
            } else {
                c.insert(idx, st);
            }
        } else if st == pre_state {
            c.remove(&idx);
        } else {
            c.insert(idx, st);
        }
        mirror();
        Some((old, was_edited))
    }

    /// Drop an overlay entry if it still holds `st` (used when an edit returns
    /// an Overworld cell to its generated base state after mirroring).
    pub(crate) fn prune_cell_if_eq(&self, key: &DimChunkKey, idx: u32, st: u32) {
        let mut w = self.chunks.write(key);
        if let Some(c) = w.get_mut(key) {
            if c.get(&idx).copied() == Some(st) {
                c.remove(&idx);
            }
        }
    }

    /// Atomically apply a chunk's bulk edit batch and mirror it into
    /// `SECTION_STORE` under the same overlay shard lock.
    pub(crate) fn write_chunk_bulk_mirrored(
        &self,
        key: DimChunkKey,
        prepared: &[(i32, i32, i32, u32, u32, u32)],
        changed: &mut Vec<(i32, i32, i32, u32, u32)>,
        mirror: impl FnOnce(),
    ) {
        let mut w = self.chunks.write(&key);
        let c = w.entry(key).or_default();
        for &(x, y, z, st, cell, base) in prepared {
            let old = c.get(&cell).copied().unwrap_or(base);
            if st == base {
                c.remove(&cell);
            } else {
                c.insert(cell, st);
            }
            if st != old {
                changed.push((x, y, z, old, st));
            }
        }
        mirror();
    }

    /// Bulk-import chunk edit sets from an Anvil world load and invalidate
    /// derived chunk caches so published sections, bands, and light cannot go
    /// stale behind the new overlay.
    pub(crate) fn import_chunks<'a>(
        &self,
        chunks: impl IntoIterator<Item = (DimChunkKey, &'a HashMap<u32, u32>)>,
        invalidate_derived: impl FnOnce(),
    ) {
        {
            let mut w = self.chunks.write_all();
            for (key, edits) in chunks {
                w.entry(key)
                    .or_default()
                    .extend(edits.iter().map(|(&k, &v)| (k, v)));
            }
        }
        invalidate_derived();
    }

    /// Insert a generated-feature block state if the overlay cell has no edit
    /// yet, mirroring a newly inserted state into `SECTION_STORE` under the
    /// same shard lock. Returns the cell's actual state in the overlay.
    pub(crate) fn insert_generated_if_absent_mirrored(
        &self,
        key: DimChunkKey,
        idx: u32,
        state: u32,
        mirror: impl FnOnce(),
    ) -> u32 {
        let mut w = self.chunks.write(&key);
        let chunk = w.entry(key).or_default();
        if let Some(&existing) = chunk.get(&idx) {
            return existing;
        }
        chunk.insert(idx, state);
        mirror();
        state
    }

    /// Remove and return one chunk's overlay edits during residency eviction.
    pub(crate) fn evict_chunk(&self, key: &DimChunkKey) -> Option<HashMap<u32, u32>> {
        self.chunks.remove(key)
    }

    /// Restore an archived chunk's overlay edits during residency rehydration.
    pub(crate) fn rehydrate_chunk(&self, key: DimChunkKey, edits: HashMap<u32, u32>) {
        let _ = self.chunks.insert(key, edits);
    }

    /// Clear the entire overlay for a world load/reset and synchronously
    /// clear all derived chunk caches (sections, bands, sky floors, light).
    pub(crate) fn clear_for_world_load(&self, clear_derived: impl FnOnce()) {
        self.chunks.clear();
        clear_derived();
    }
}

#[cfg(test)]
mod test_impl {
    use super::*;

    impl<V> ShardsRead<'_, V> {
        #[cfg(megu_vanilla_data)]
        pub(crate) fn to_map(&self) -> HashMap<DimChunkKey, V>
        where
            V: Clone,
        {
            self.iter().map(|(k, v)| (*k, v.clone())).collect()
        }
    }

    impl<V> ShardsWrite<'_, V> {
        pub(crate) fn get_mut(&mut self, key: &DimChunkKey) -> Option<&mut V> {
            self.guards[chunk_shard_of(key)].get_mut(key)
        }

        pub(crate) fn insert(&mut self, key: DimChunkKey, value: V) -> Option<V> {
            self.guards[chunk_shard_of(&key)].insert(key, value)
        }

        #[cfg(megu_vanilla_data)]
        pub(crate) fn remove(&mut self, key: &DimChunkKey) -> Option<V> {
            self.guards[chunk_shard_of(key)].remove(key)
        }

        pub(crate) fn len(&self) -> usize {
            self.guards.iter().map(|g| g.len()).sum()
        }

        pub(crate) fn drain_into(&mut self, out: &mut HashMap<DimChunkKey, V>) {
            for g in self.guards.iter_mut() {
                out.extend(g.drain());
            }
        }

        pub(crate) fn restore(&mut self, map: HashMap<DimChunkKey, V>) {
            self.clear();
            for (key, value) in map {
                self.insert(key, value);
            }
        }
    }

    impl<V> ShardedChunks<V> {
        #[cfg(megu_vanilla_data)]
        pub(crate) fn contains_key(&self, key: &DimChunkKey) -> bool {
            self.read(key).contains_key(key)
        }

        pub(crate) fn take_all(&self) -> HashMap<DimChunkKey, V> {
            let mut all = self.write_all();
            let mut out = HashMap::with_capacity(all.len());
            all.drain_into(&mut out);
            out
        }

        pub(crate) fn restore_all(&self, map: HashMap<DimChunkKey, V>) {
            self.write_all().restore(map);
        }
    }

    impl WorldOverlay {
        pub(crate) fn write(
            &self,
            key: &DimChunkKey,
        ) -> RwLockWriteGuard<'_, ChunkShardMap<HashMap<u32, u32>>> {
            self.chunks.write(key)
        }

        pub(crate) fn write_all(&self) -> ShardsWrite<'_, HashMap<u32, u32>> {
            self.chunks.write_all()
        }

        pub(crate) fn insert(
            &self,
            key: DimChunkKey,
            value: HashMap<u32, u32>,
        ) -> Option<HashMap<u32, u32>> {
            self.chunks.insert(key, value)
        }

        pub(crate) fn remove(&self, key: &DimChunkKey) -> Option<HashMap<u32, u32>> {
            self.chunks.remove(key)
        }

        pub(crate) fn clear(&self) {
            self.chunks.clear();
        }

        pub(crate) fn take_all(&self) -> HashMap<DimChunkKey, HashMap<u32, u32>> {
            self.chunks.take_all()
        }

        pub(crate) fn restore_all(&self, map: HashMap<DimChunkKey, HashMap<u32, u32>>) {
            self.chunks.restore_all(map);
        }

        #[cfg(megu_vanilla_data)]
        pub(crate) fn contains_key(&self, key: &DimChunkKey) -> bool {
            self.chunks.contains_key(key)
        }
    }
}
