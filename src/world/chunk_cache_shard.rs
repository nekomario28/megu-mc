// SPDX-License-Identifier: LGPL-3.0-or-later
// Wave 6A-4 P1-2: the `0x27` `map_chunk` metadata cache and its validation
// inputs, spliced into `src/main.rs` with `include!` so every item here is a
// crate-root item and shares the composition root's `use` set.
//
// The cache used to be one `Mutex<MapChunkCache>` for the whole server, so every
// chunk-delivery worker that missed — the cold-load case, which is every chunk
// a second player joins into — serialized on that single lock for its lookup,
// its signature re-read and its LRU push. It is now spread over the same 64
// independent lock domains `ShardedChunks` uses for the block overlay, so two
// workers encoding different chunks never touch the same mutex.
pub(crate) use super::*;
/// One cached `map_chunk` validation record, keyed by `(dim, cx, cz, occluded)` (M3 P5).
///
/// Streaming the same chunk to a second player rebuilt the entire 0x27 payload —
/// heightmaps, the terrain encode, the sign block entities, the light arrays — per
/// player. Because block/sky light also read the 3x3 neighborhood (`world()`,
/// `sky_floors`, and neighbor `GenSources`), a cached entry is keyed by
/// `(dim, cx, cz)` and validated against:
/// 1. the 3x3 `chunk_version_dim` tuple (catches block/torch/lava edits in the chunk or
///    any of its 8 neighbors),
/// 2. `map_chunk_sig(dim, cx, cz, gen)` (catches sign text edits, dimension-keyed spawner
///    changes, and differing neighbor generated-emitter sets in `gen`).
///
/// The entry also retains the chunk's own generated emitters (`own_emitters`) so a cache
/// hit populates the caller's `GenSources` identically to `build_map_chunk` — required
/// by `light_dirty_for_dim` and later `update_light_packet_dim` calls. The list is shared
/// behind one `Arc`, so a hit clones a refcount instead of re-copying the emitter set
/// while it still holds the shard lock; the copy into `GenSources` (whose value type is
/// owned by `src/play_protocol.rs`, outside this file) then happens after the unlock.
pub(crate) struct MapChunkEntry {
    versions: [u64; 9],
    sig: u64,
    own_emitters: Arc<[((i32, i32, i32), u8)]>,
    #[cfg(not(feature = "mod-suite"))]
    payload: Arc<[u8]>,
}

/// Cache key: the chunk, its dimension and the surface/occluded lane split.
type MapChunkCacheKey = (DimId, i32, i32, bool);

/// Independent lock domains the metadata cache spreads its entries across.
const MAP_CHUNK_SHARDS: usize = MAP_SHARDS;

/// One lock domain of `MAP_CHUNK_CACHE`: an entry map, the per-shard LRU order
/// that bounds it, and the generator generation the map was built under.
#[derive(Default)]
pub(crate) struct MapChunkShard {
    pub(crate) map: worldgen::CoordMap<MapChunkCacheKey, MapChunkEntry>,
    pub(crate) order: std::collections::VecDeque<MapChunkCacheKey>,
    generation: u64,
}

impl MapChunkShard {
    /// Drop everything if the generator has been replaced since the last entry was stored.
    pub(crate) fn sync_generation(&mut self) {
        let seq = current_gen_seq();
        if self.generation != seq {
            self.map.clear();
            self.order.clear();
            self.generation = seq;
        }
    }
}

/// A metadata-cache lock domain. `repr(align(128))` gives each shard's mutex a
/// cache line of its own, so a store on one shard does not invalidate the line a
/// neighbouring shard's lookup is reading.
#[repr(align(128))]
pub(crate) struct MapChunkShardLock {
    pub(crate) lock: Mutex<MapChunkShard>,
}

/// The sharded metadata cache: `MAP_CHUNK_SHARDS` independent lock domains.
pub(crate) struct MapChunkCacheShards {
    pub(crate) shards: Box<[MapChunkShardLock; MAP_CHUNK_SHARDS]>,
}

pub(crate) static MAP_CHUNK_CACHE: OnceLock<MapChunkCacheShards> = OnceLock::new();

/// Entries retained in the `map_chunk` metadata cache; scaled down on <= 2.5 GiB hosts.
const MAP_CHUNK_CACHE_CAP: usize = 1024;

#[inline]
pub(crate) fn map_chunk_cache_cap() -> usize {
    if connection_limits::low_memory_mode() {
        128
    } else {
        MAP_CHUNK_CACHE_CAP
    }
}

/// Per-shard share of [`map_chunk_cache_cap`]: the configured total divides
/// evenly by the shard count (1024/64 = 16, 128/64 = 2), so the whole cache stays
/// bounded to exactly the configured entry count. Eviction is each shard's own
/// LRU over its slice, which is the price of never taking a global lock.
#[inline]
fn map_chunk_shard_cap() -> usize {
    map_chunk_cache_cap().div_ceil(MAP_CHUNK_SHARDS).max(1)
}

/// The lock domain that owns `key`. The index is `chunk_shard_of`, so both lanes
/// of one chunk (`occluded` splits them) share a shard and a worker that encodes
/// a chunk's surface and occluded frames takes the same mutex twice, never two.
#[inline]
fn map_chunk_cache_shard(key: &MapChunkCacheKey) -> &'static Mutex<MapChunkShard> {
    let all = MAP_CHUNK_CACHE.get_or_init(|| MapChunkCacheShards {
        shards: Box::new(std::array::from_fn(|_| MapChunkShardLock {
            lock: Mutex::new(MapChunkShard::default()),
        })),
    });
    &all.shards[chunk_shard_of(&(key.0, key.1, key.2))].lock
}

/// The entry's stored signature when its 3x3 version tuple still matches: the
/// candidate `map_chunk_lane` re-derives `map_chunk_sig` for.
pub(crate) fn map_chunk_cache_sig(key: &MapChunkCacheKey, versions: &[u64; 9]) -> Option<u64> {
    let mut shard = map_chunk_cache_shard(key)
        .lock_unpoison();
    shard.sync_generation();
    shard
        .map
        .get(key)
        .and_then(|e| (e.versions == *versions).then_some(e.sig))
}

/// A metadata hit validated against both the version tuple and the signature.
pub(crate) struct MapChunkCacheHit {
    pub(crate) own_emitters: Arc<[((i32, i32, i32), u8)]>,
    #[cfg(not(feature = "mod-suite"))]
    pub(crate) payload: Arc<[u8]>,
}

/// A fully validated hit, taken under one shard lock: both the emitter list and
/// (without the shared state-store frame cache) the payload bytes are `Arc`
/// clones, so the lock is released before anything is copied.
pub(crate) fn map_chunk_cache_hit(
    key: &MapChunkCacheKey,
    versions: &[u64; 9],
    sig: u64,
) -> Option<MapChunkCacheHit> {
    let mut shard = map_chunk_cache_shard(key)
        .lock_unpoison();
    shard.sync_generation();
    let entry = shard.map.get(key)?;
    if entry.versions != *versions || entry.sig != sig {
        return None;
    }
    Some(MapChunkCacheHit {
        own_emitters: Arc::clone(&entry.own_emitters),
        #[cfg(not(feature = "mod-suite"))]
        payload: Arc::clone(&entry.payload),
    })
}

/// What `map_chunk_lane` hands [`map_chunk_cache_store`] after a fresh encode.
pub(crate) struct MapChunkCacheInsert {
    pub(crate) key: MapChunkCacheKey,
    pub(crate) versions: [u64; 9],
    pub(crate) sig: u64,
    pub(crate) own_emitters: Arc<[((i32, i32, i32), u8)]>,
    #[cfg(not(feature = "mod-suite"))]
    pub(crate) payload: Arc<[u8]>,
}

/// Store one freshly encoded chunk and evict its shard's oldest entry past the cap.
pub(crate) fn map_chunk_cache_store(insert: MapChunkCacheInsert) {
    let key = insert.key;
    let entry = MapChunkEntry {
        versions: insert.versions,
        sig: insert.sig,
        own_emitters: insert.own_emitters,
        #[cfg(not(feature = "mod-suite"))]
        payload: insert.payload,
    };
    let mut shard = map_chunk_cache_shard(&key)
        .lock_unpoison();
    shard.sync_generation();
    if shard.map.insert(key, entry).is_none() {
        shard.order.push_back(key);
    }
    let limit = map_chunk_shard_cap();
    while shard.order.len() > limit {
        if let Some(old) = shard.order.pop_front() {
            shard.map.remove(&old);
        }
    }
}

/// Canonical shared backing store for complete chunk-packet frames. The local
/// metadata cache above decides whether the frame is valid for these exact
/// generation/light/signature inputs; this store owns the immutable bytes and
/// their bounded LRU/generation invalidation. `compression_threshold` is used
/// as the lane discriminator (`-1` surface, `1` occluded), not as the network
/// compression setting, because the payload here is the uncompressed 0x27
/// frame before per-connection compression.
#[cfg(feature = "mod-suite")]
pub(crate) fn state_chunk_packet_cache() -> &'static Mutex<megu_state_store::chunk_packet_cache::ChunkPacketCache> {
    static CACHE: OnceLock<Mutex<megu_state_store::chunk_packet_cache::ChunkPacketCache>> =
        OnceLock::new();
    CACHE.get_or_init(|| {
        let (max_entries, max_bytes) = if connection_limits::low_memory_mode() {
            (64, 4 * 1024 * 1024)
        } else {
            (256, 16 * 1024 * 1024)
        };
        Mutex::new(megu_state_store::chunk_packet_cache::ChunkPacketCache::new(
            max_entries,
            max_bytes,
        ))
    })
}

#[cfg(feature = "mod-suite")]
pub(crate) fn state_chunk_packet_key(
    dim: DimId,
    cx: i32,
    cz: i32,
    occluded: bool,
) -> megu_state_store::chunk_packet_cache::ChunkPacketKey {
    megu_state_store::chunk_packet_cache::ChunkPacketKey {
        dim: dim.raw(),
        cx,
        cz,
        compression_threshold: if occluded { 1 } else { -1 },
    }
}

/// Snapshot the center chunk's full write version plus its 8 neighbors' light
/// (opacity/emission) versions: a neighbor write that changes neither opacity
/// nor emission (such as a leaf `distance` tick) cannot alter `(cx, cz)`'s
/// encoded blocks or light arrays.
pub(crate) fn chunk_versions_3x3(dim: DimId, cx: i32, cz: i32) -> [u64; 9] {
    let center_ver = chunk_version_dim(dim, cx, cz);
    let light_guard = chunk_opacity_versions()
        .lock_unpoison();
    let mut out = [0u64; 9];
    let mut i = 0;
    for dx in -1..=1 {
        for dz in -1..=1 {
            out[i] = if dx == 0 && dz == 0 {
                center_ver
            } else {
                light_guard
                    .get(&(dim, cx + dx, cz + dz))
                    .copied()
                    .unwrap_or(0)
            };
            i += 1;
        }
    }
    out
}

/// Order-independent FNV-1a signature of the chunk's non-versioned payload inputs:
/// signs and dimension-keyed generated spawners (position + NBT), the settled
/// light revision — or, while light is unsettled, the 8 neighbor chunks'
/// generated emitters in `gen`, which the fallback light arrays still read.
pub(crate) fn map_chunk_sig(dim: DimId, cx: i32, cz: i32, gen: &GenSources) -> u64 {
    const OFFSET: u64 = megu_core::hash::FNV1A64_OFFSET_BASIS;
    const PRIME: u64 = megu_core::hash::FNV1A64_PRIME;
    let mut sign_acc = 0u64;
    let mut sign_count = 0u64;
    for ((_, x, y, z), sign) in signs_in_chunk(dim, cx, cz) {
        let mut h = OFFSET;
        for v in [x, y, z] {
            h = (h ^ v as u64).wrapping_mul(PRIME);
        }
        h = (h ^ u64::from(sign.hanging)).wrapping_mul(PRIME);
        h = (h ^ u64::from(sign.meta.is_waxed)).wrapping_mul(PRIME);
        for (lines, side_meta) in [
            (&sign.front_lines, &sign.meta.front),
            (&sign.back_lines, &sign.meta.back),
        ] {
            h = (h ^ u64::from(side_meta.has_glowing_text)).wrapping_mul(PRIME);
            for b in side_meta.color.bytes() {
                h = (h ^ b as u64).wrapping_mul(PRIME);
            }
            for line in lines.iter() {
                h = (h ^ 0xff).wrapping_mul(PRIME);
                for b in line.bytes() {
                    h = (h ^ b as u64).wrapping_mul(PRIME);
                }
            }
        }
        sign_acc = sign_acc.wrapping_add(h);
        sign_count += 1;
    }
    let mut spawner_acc = 0u64;
    let mut spawner_count = 0u64;
    for ((px, py, pz), ty, nbt) in generated_spawner_chunk_entities(dim, cx, cz) {
        let mut h = OFFSET;
        for v in [px, py, pz] {
            h = (h ^ v as u64).wrapping_mul(PRIME);
        }
        h = (h ^ ty as u64).wrapping_mul(PRIME);
        for &b in &nbt {
            h = (h ^ b as u64).wrapping_mul(PRIME);
        }
        spawner_acc = spawner_acc.wrapping_add(h);
        spawner_count += 1;
    }
    let mut h = OFFSET;
    let settled = settled_live_light(dim, cx, cz);
    let light_revision = settled.as_ref().map_or(0, |light| light.revision);
    for v in [
        sign_acc,
        sign_count,
        spawner_acc,
        spawner_count,
        light_revision,
    ] {
        h = (h ^ v).wrapping_mul(PRIME);
    }
    // `gen` emitters only reach the emitted bytes while live light is unsettled:
    // `block_light_sections_dim` returns the settled arrays before reading `gen`,
    // so hashing the caller's fill state would make every shareable frame look
    // distinct to each connection. Unsettled chunks stay connection-local —
    // their fallback light genuinely reads `gen`.
    if settled.is_none() {
        for dx in -1..=1 {
            for dz in -1..=1 {
                if dx == 0 && dz == 0 {
                    continue;
                }
                h = (h ^ ((dx + 2) as u64 * 7 + (dz + 2) as u64)).wrapping_mul(PRIME);
                if let Some(list) = gen.get(&(cx + dx, cz + dz)) {
                    if !list.is_empty() {
                        h = (h ^ list.len() as u64).wrapping_mul(PRIME);
                        for ((ex, ey, ez), lum) in list {
                            for v in [*ex as u64, *ey as u64, *ez as u64, *lum as u64] {
                                h = (h ^ v).wrapping_mul(PRIME);
                            }
                        }
                    }
                }
            }
        }
    }
    h
}
