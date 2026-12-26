// SPDX-License-Identifier: LGPL-3.0-or-later

/// The login burst's radius: vanilla `placeNewPlayer` lands the client on the
/// spawn section and `PlayerChunkSender` streams the tracked region at the
/// negotiated pace behind it. The burst here is the inner ring a client needs to
/// stand on — two chunks, so login never waits on a full-view rebuild — and the
/// per-tick pump streams the rest of the negotiated view from the same window.
const LOGIN_BURST_RADIUS: i32 = 2;

/// The login path's own chunk window: the spawn column's inner ring, clamped to
/// the player's negotiated view so a small view never asks for more than it
/// tracks. The configured view distance is filled by the ordinary chunk
/// delivery loop after the player is registered — and, because admission is the
/// column's own availability rather than the connection's cached emitters, that
/// loop really does stream every column the burst leaves behind.
fn initial_chunk_window(x: f64, z: f64, view: i32) -> ChunkWindow {
    ChunkWindow::at(x, z, view.clamp(0, LOGIN_BURST_RADIUS))
}

/// Replace the full light lists from map_chunk's cached payload with sparse
/// lists. Block and biome palettes still carry one record per vertical section.
fn cull_chunk_light(packet: &mut Vec<u8>, dim: DimId) {
    const ARRAY_WIRE_SIZE: usize = 2 + 2048;
    let all = dim.light_mask_longs();
    let words = all.len();
    let block_count = dim.light_sections();
    let sky_count = if worldgen::has_skylight(dim) {
        block_count
    } else {
        0
    };
    // VarInt-coded `long[]` length; every count here stays under 128 except a
    // very tall dimension's array counts.
    let varint_len = |v: usize| megu_core::varint::varlong_i64_len(v as i64);
    // two full bitsets, two empty ones, the two array-count VarInts, then the
    // two counted array lists.
    let suffix_size = 2 * (1 + 8 * words)
        + 2
        + varint_len(sky_count)
        + varint_len(block_count)
        + (sky_count + block_count) * ARRAY_WIRE_SIZE;
    let Some(start) = packet.len().checked_sub(suffix_size) else {
        return;
    };
    let mut light = &packet[start..];
    let read_mask = |light: &mut &[u8]| -> Option<Vec<u64>> {
        let count = usize::try_from(read_protocol_i32(light)?).ok()?;
        if count * 8 > light.len() {
            return None;
        }
        let (raw, rest) = light.split_at(count * 8);
        *light = rest;
        Some(
            raw.as_chunks::<8>().0.iter()
                .map(|w| u64::from_be_bytes(*w))
                .collect(),
        )
    };
    // The two full-coverage masks: sky is `all` for a lit dimension and an
    // all-zero bitset (zero words, or padded zero words) for a dark one; the
    // block mask is always `all`. Anything else is not a full-coverage packet
    // this transform understands.
    let Some(sky_mask) = read_mask(&mut light) else {
        return;
    };
    let sky_ok = if sky_count == 0 {
        sky_mask.iter().all(|w| *w == 0)
    } else {
        sky_mask == all
    };
    let block_ok = read_mask(&mut light).is_some_and(|m| m == all);
    if !sky_ok || !block_ok {
        return;
    }
    if !light.starts_with(&[0, 0]) {
        return;
    }
    light = &light[2..];
    let mut lists = [Vec::with_capacity(sky_count), Vec::with_capacity(block_count)];
    for (arrays, count) in lists.iter_mut().zip([sky_count, block_count]) {
        if read_protocol_i32(&mut light) != Some(count as i32) {
            return;
        }
        for _ in 0..count {
            if read_protocol_i32(&mut light) != Some(2048) || light.len() < 2048 {
                return;
            }
            let (array, rest) = light.split_at(2048);
            arrays.push(array);
            light = rest;
        }
    }
    if !light.is_empty() {
        return;
    }
    let bands = lists.each_ref().map(|arrays| {
        let nonempty: Vec<_> = arrays
            .iter()
            .map(|section| section[0] != 0 || uniform_section(section) != Some(0))
            .collect();
        // Full light-engine band, including the two boundary sections. A
        // nonzero light array can belong to an all-air block section.
        light_sections_in_band(&nonempty, 0, arrays.len().saturating_sub(1))
    });
    let [(sky, empty_sky), (block, empty_block)] = std::array::from_fn(|layer| {
        let mut present = vec![0u64; lists[layer].len().div_ceil(64)];
        for &i in &bands[layer] {
            present[i / 64] |= 1 << (i % 64);
        }
        let full = if lists[layer].len() == block_count {
            all.clone()
        } else {
            Vec::new()
        };
        let empty = full
            .iter()
            .zip(&present)
            .map(|(a, p)| a ^ p)
            .collect::<Vec<u64>>();
        (present, empty)
    });
    let array_bytes = (bands[0].len() + bands[1].len()) * ARRAY_WIRE_SIZE;
    let mut sparse = Vec::with_capacity(4 * (1 + 8 * words) + 2 + array_bytes);
    for mask in [&sky, &block, &empty_sky, &empty_block] {
        write_light_bitset(&mut sparse, mask);
    }
    for (band, arrays) in bands.iter().zip(&lists) {
        write_varint(&mut sparse, band.len() as i64);
        for &i in band {
            write_varint(&mut sparse, 2048);
            sparse.extend_from_slice(arrays[i]);
        }
    }
    packet.truncate(start);
    packet.extend_from_slice(&sparse);
}

fn chunk_packet_cache() -> &'static Mutex<connection_limits::ChunkPacketCache> {
    static CACHE: OnceLock<Mutex<connection_limits::ChunkPacketCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(connection_limits::ChunkPacketCache::new()))
}

/// FNV-1a combine step, matching `map_chunk_sig`'s combiner.
fn chunk_packet_mix(h: u64, v: u64) -> u64 {
    (h ^ v).wrapping_mul(megu_core::hash::FNV1A64_PRIME)
}

/// The revision a shared `0x27` frame is gated on: every input the sent bytes
/// can carry. The 3x3 `chunk_versions` tuple moves on any `set_block*` write in
/// the chunk or a neighbour (block edits and the light updates they cause),
/// `map_chunk_sig` covers signs, dimension-keyed spawners, the neighbour generated
/// emitters in `gen` and the settled light revision, and the fingerprint
/// covers the live block entities `splice_chunk_block_entities` merges in.
fn chunk_packet_revision(
    versions: &[u64; 9],
    sig: u64,
    block_entities: &[ChunkBlockEntity],
) -> u64 {
    let mut h = megu_core::hash::FNV1A64_OFFSET_BASIS;
    for &v in versions {
        h = chunk_packet_mix(h, v);
    }
    h = chunk_packet_mix(h, sig);
    for ((x, y, z), wire_id, nbt) in block_entities {
        for v in [*x as u64, *y as u64, *z as u64, *wire_id as u64] {
            h = chunk_packet_mix(h, v);
        }
        for &b in nbt {
            h = chunk_packet_mix(h, u64::from(b));
        }
    }
    h
}

/// The compression threshold `s` negotiated, if any. Read once per
/// `stream_chunks` call: the frames the cache hands out are shared, so the
/// per-packet `send_packet` lookup is not repeated per chunk.
fn socket_compression(s: &TcpStream) -> Option<usize> {
    let state = wire_state(socket_key(s))?;
    let compression = state.lock().unwrap_or_else(|e| e.into_inner()).compression;
    compression
}

fn write_shared_frame_arc(s: &mut TcpStream, frame: Arc<[u8]>) -> std::io::Result<()> {
    write_raw_frame_arc(s, frame)
}

/// The shared `0x27` frame for `(dim, cx, cz)` at its current world revision.
/// On a miss the packet is rebuilt exactly as before — `map_chunk`, the live
/// block-entity splice, the light cull — then stored under the revision the
/// build started from only when those inputs held to the end; a mid-build edit
/// gets correct bytes that are simply not cached.
///
/// `occluded` selects the anti-xray lane: `true` is the surface player's
/// masked chunk, `false` the real one. The lanes are separate cache keys, so
/// every surface reader shares one `Arc` and every underground reader another.
fn conn_prof() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("MEGU_CONN_PROF").is_some())
}
/// The cache key a `0x27` frame is shared under: dimension, column and the
/// anti-xray occlusion lane (`true` is the surface player's masked chunk,
/// `false` the real one — the lanes never share a frame).
type ChunkFrameKey = (DimId, i32, i32, bool);

/// Everything a `0x27` frame build needs that is fixed at request time. The
/// entities and revision are computed on the requesting thread — the revision
/// has to be taken against *its* `gen` fill state, which also makes the plan
/// the dedup contract a pool worker builds against.
struct ChunkFramePlan {
    key: ChunkFrameKey,
    generation: u64,
    revision: u64,
    entities: Vec<ChunkBlockEntity>,
}

/// `MEGU_CHUNK_PROF` gates the chunk-cache and chunk-epoch trace lines.
///
/// Those lines sit on the per-frame chunk path and on `bump_world_epoch_dim`,
/// which every block write reaches — `std::env::var_os` there takes the process
/// environment lock (a glibc `__environ` read) on each lookup. Nothing sets the
/// variable at run time, so it is resolved once for the process.
fn chunk_prof_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("MEGU_CHUNK_PROF").is_some())
}

/// The live block-entity slice a `0x27` frame splices in, with the anti-xray
/// filters the send path applies — buried entity NBT (chests, barrels,
/// suspicious sand/gravel LootTableSeed, vaults) stays hidden until exposed,
/// and the occluded lane strips everything under the ceiling — sorted so the
/// spliced bytes and their fingerprint are deterministic across readers.
fn chunk_frame_entities(dim: DimId, cx: i32, cz: i32, occluded: bool) -> Vec<ChunkBlockEntity> {
    let mut entities = live_chunk_block_entities(dim, cx, cz);
    // Nothing to filter, sort or fingerprint, and the occlusion ceiling below is
    // a 256-cell surface scan. Most chunks carry no block entities at all, so
    // this is the common exit.
    if entities.is_empty() {
        return entities;
    }
    if anti_xray_enabled() {
        entities.retain(|&((x, y, z), _, _)| block_exposed_dim(dim, x, y, z));
    }
    if occluded {
        if let Some(ceil) = underground_occlude_ceil(dim, cx, cz) {
            entities.retain(|&((_, y, _), _, _)| y >= ceil);
        }
    }
    entities.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
    entities
}

/// Probe the shared cache for `(generation, key, revision, compression)`. A
/// cached plain frame is deflated outside the cache mutex, then re-inserted so
/// every later compressed reader shares the stored `Arc`.
fn lookup_cached_frame(
    generation: u64,
    key: ChunkFrameKey,
    revision: u64,
    compression: Option<usize>,
) -> Option<(Arc<[u8]>, Vec<((i32, i32, i32), u8)>)> {
    let found = chunk_packet_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .lookup_frame(generation, key, revision, compression)?;
    match found {
        connection_limits::CachedFrameLookup::Ready(frame, emitters) => Some((frame, emitters)),
        connection_limits::CachedFrameLookup::Plain(plain, emitters) => {
            let threshold = compression?;
            let mut body = &plain[..];
            let _ = read_protocol_i32(&mut body);
            let frame: Arc<[u8]> =
                Arc::from(connection_limits::encode_compressed_frame(body, threshold));
            let mut cache = chunk_packet_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let frame = cache.insert_framed(
                generation,
                key,
                revision,
                emitters.clone(),
                Some(threshold),
                frame,
            );
            Some((frame, emitters))
        }
    }
}

/// The result of probing the shared `ChunkPacketCache` before a build.
enum ChunkFrameLookup {
    /// The wire frame, ready to write; the chunk's own emitters are already
    /// restored into `gen` exactly as a rebuild would record them.
    Hit(Arc<[u8]>),
    /// No current entry — the caller either builds inline or hands the plan to
    /// the async delivery pool.
    Miss(Box<ChunkFramePlan>),
}

/// Probe the shared `ChunkPacketCache` for `(dim, cx, cz)` at the revision the
/// caller's world state implies. Everything the sent bytes can carry is folded
/// into the revision — the 3x3 `chunk_versions`, `map_chunk_sig`, and the live
/// block entities — so a hit is byte-for-byte what a rebuild would emit.
fn chunk_frame_lookup(
    compression: Option<usize>,
    gen: &mut GenSources,
    dim: DimId,
    cx: i32,
    cz: i32,
    occluded: bool,
) -> ChunkFrameLookup {
    let key = (dim, cx, cz, occluded);
    let generation = current_gen_seq();
    let entities = chunk_frame_entities(dim, cx, cz, occluded);
    let versions = chunk_versions_3x3(dim, cx, cz);
    let revision = chunk_packet_revision(&versions, map_chunk_sig(dim, cx, cz, gen), &entities);
    if let Some((frame, emitters)) = lookup_cached_frame(generation, key, revision, compression) {
        if chunk_prof_enabled() {
            static HITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            eprintln!("[chunk-cache] hit cx={cx} cz={cz} total={}", HITS.fetch_add(1, Ordering::Relaxed) + 1);
        }
        // A hit restores the chunk's own emitters into `gen` exactly as a
        // rebuild would; `light_dirty_for_dim` reads them below.
        gen.insert((cx, cz), emitters);
        return ChunkFrameLookup::Hit(frame);
    }
    if chunk_prof_enabled() {
        static MISSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        eprintln!(
            "[chunk-cache] miss cx={cx} cz={cz} occ={occluded} rev={revision} sig={} vers={:?} ents={} genfill={} total={}",
            map_chunk_sig(dim, cx, cz, gen),
            versions,
            entities.len(),
            gen.len(),
            MISSES.fetch_add(1, Ordering::Relaxed) + 1,
        );
    }
    ChunkFrameLookup::Miss(Box::new(ChunkFramePlan {
        key,
        generation,
        revision,
        entities,
    }))
}

/// The inline build behind a `ChunkFrameLookup::Miss`: `map_chunk_lane`, the
/// live block-entity splice and the light cull on the calling thread, then
/// stored under the plan's revision only when its inputs held for the whole
/// build — a mid-build edit gets correct bytes that are simply not cached.
fn build_chunk_frame_inline(
    plan: ChunkFramePlan,
    gen: &mut GenSources,
    compression: Option<usize>,
) -> Arc<[u8]> {
    let (dim, cx, cz, occluded) = plan.key;
    let versions_before = chunk_versions_3x3(dim, cx, cz);
    let built = map_chunk_lane(cx, cz, dim, gen, occluded);
    let emitters = gen.get(&(cx, cz)).cloned().unwrap_or_default();
    let still_current = chunk_versions_3x3(dim, cx, cz) == versions_before;
    let post_revision = chunk_packet_revision(
        &versions_before,
        map_chunk_sig(dim, cx, cz, gen),
        &plan.entities,
    );
    let (_, packet) = encode_play_level_chunk_with_light(built, plan.entities, dim);
    // Frame (and deflate when compression is enabled) off-lock so other
    // connection threads and workers never stall behind zlib on the cache mutex.
    let frame = connection_limits::ChunkPacketCache::frame_uncached(&packet, compression);
    if !still_current {
        if chunk_prof_enabled() {
            static STALE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            eprintln!("[chunk-cache] stale cx={cx} cz={cz} rev={} total={}", plan.revision, STALE.fetch_add(1, Ordering::Relaxed) + 1);
        }
        return frame;
    }
    let mut cache = chunk_packet_cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.insert_framed(
        plan.generation,
        plan.key,
        post_revision,
        emitters,
        compression,
        frame,
    )
}

/// The shared `0x27` frame for `(dim, cx, cz)` at its current world revision,
/// built inline on the calling thread. The synchronous counterpart of the
/// `async_chunk_delivery` pool's worker arm — used by the lane resend, by the
/// `MEGU_ASYNC_CHUNK_DELIVERY=0` escape hatch, and as the fallback for every
/// declined or failed async build.
fn cached_chunk_frame(
    compression: Option<usize>,
    gen: &mut GenSources,
    dim: DimId,
    cx: i32,
    cz: i32,
    occluded: bool,
) -> Arc<[u8]> {
    match chunk_frame_lookup(compression, gen, dim, cx, cz, occluded) {
        ChunkFrameLookup::Hit(frame) => frame,
        ChunkFrameLookup::Miss(plan) => build_chunk_frame_inline(*plan, gen, compression),
    }
}

// ---------- async chunk-frame delivery pool ----------
//
// `stream_chunks` used to run the whole `ChunkFrameLookup::Miss` build inline:
// populate under the generator lock, the per-section encode, the light cull,
// then the first reader's zlib pass — ~a second of serial work when a moving
// player crossed into ungenerated ground, multiplied by every player crossing
// the same ground. The `async_chunk_delivery` pool runs the identical build on
// bounded workers instead: the send loop enqueues every miss up front and only
// waits on the frame it is about to write, so workers finish the rest of the
// batch while earlier frames are on the wire, and two players walking toward
// the same column share one build.

/// What one finished worker build hands back to its waiters.
enum FrameOutcome {
    /// The packet landed in the shared `ChunkPacketCache` under the revision
    /// the worker computed after generation — and the requester's negotiated
    /// wire form was built off-lock on the worker thread. Carrying `frame`,
    /// `own_emitters`, and `compression` directly lets `stream_chunk_frames_async`
    /// hand the `Arc` straight to the socket without re-locking the cache or
    /// re-hashing `chunk_frame_entities` / `chunk_versions_3x3`.
    Cached {
        frame: Arc<[u8]>,
        own_emitters: Vec<((i32, i32, i32), u8)>,
        compression: Option<usize>,
    },
    /// Fresh bytes that could not be stored — a mid-build edit invalidated
    /// the inputs — so the waiter frames them uncached exactly as the inline
    /// path does.
    Uncached {
        packet: Vec<u8>,
        own_emitters: Vec<((i32, i32, i32), u8)>,
    },
}

/// One queued frame build. `gen` is the requester's 3x3 emitter snapshot — the
/// only `GenSources` window `map_chunk_sig` and the unsettled-light fallback
/// read — cloned so the worker touches no per-connection state.
struct FrameJob {
    plan: ChunkFramePlan,
    gen: GenSources,
    compression: Option<usize>,
    gen_ticket: Option<stream_gen::Ticket>,
}

/// The worker arm: wait for the chunk's streamed generation (the ticket the
/// requester already took out, so terrain is ready or `pop_done` on arrival),
/// then run the byte-identical build `build_chunk_frame_inline` performs —
/// `map_chunk_lane`, splice, light cull — and store it under the post-build
/// revision only while the inputs still hold.
fn run_frame_job(job: FrameJob) -> Option<FrameOutcome> {
    let (dim, cx, cz, occluded) = job.plan.key;
    // A worldgen re-init between request and build makes the plan's inputs
    // stale: decline so the waiter rebuilds against live state, the same
    // escape `stream_gen`'s generation tag gives its waiters.
    if job.plan.generation != current_gen_seq() {
        return None;
    }
    if let Some(ticket) = job.gen_ticket {
        let _ = ticket.wait();
    }
    let mut gen = job.gen;
    // The entity/revision fingerprint is taken here, not carried from the
    // requester's plan: populate can place the signs, generated spawners and
    // block entities a pre-generation scan cannot see, so the revision must
    // describe the world this frame actually encodes — the same inputs a
    // post-generation `chunk_frame_lookup` computes on the send loop.
    let entities = chunk_frame_entities(dim, cx, cz, occluded);
    let versions_before = chunk_versions_3x3(dim, cx, cz);
    let revision = chunk_packet_revision(
        &versions_before,
        map_chunk_sig(dim, cx, cz, &gen),
        &entities,
    );
    // A racing requester's build may have landed while this job queued or
    // generated — the dedup window ends at job completion, not request.
    if let Some((frame, own_emitters)) = lookup_cached_frame(
        job.plan.generation,
        job.plan.key,
        revision,
        job.compression,
    ) {
        return Some(FrameOutcome::Cached {
            frame,
            own_emitters,
            compression: job.compression,
        });
    }
    let built = map_chunk_lane(cx, cz, dim, &mut gen, occluded);
    let own_emitters = gen.get(&(cx, cz)).cloned().unwrap_or_default();
    let still_current = chunk_versions_3x3(dim, cx, cz) == versions_before;
    let post_revision = chunk_packet_revision(
        &versions_before,
        map_chunk_sig(dim, cx, cz, &gen),
        &entities,
    );
    let (_, packet) = encode_play_level_chunk_with_light(built, entities, dim);
    if !still_current {
        return Some(FrameOutcome::Uncached {
            packet,
            own_emitters,
        });
    }
    // Frame and deflate off-lock on this worker thread: with compression on,
    // zlib runs without holding `chunk_packet_cache()` and without allocating
    // a throwaway `Plain` buffer.
    let frame = connection_limits::ChunkPacketCache::frame_uncached(&packet, job.compression);
    let frame = {
        let mut cache = chunk_packet_cache().lock().unwrap_or_else(|e| e.into_inner());
        cache.insert_framed(
            job.plan.generation,
            job.plan.key,
            post_revision,
            own_emitters.clone(),
            job.compression,
            frame,
        )
    };
    Some(FrameOutcome::Cached {
        frame,
        own_emitters,
        compression: job.compression,
    })
}

/// The pool's dedup key: the cache key plus the requester's revision. Two
/// requests share one build only when they would share one frame — a pair
/// whose `gen` fills fingerprint differently (unsettled light reads `gen`)
/// builds separately exactly as the synchronous path does, while requesters
/// seeing the same world revision merge no matter which asked first.
type FramePoolKey = (DimId, i32, i32, bool, u64);

fn chunk_frame_pool() -> &'static async_chunk_delivery::Pool<FramePoolKey, FrameJob, FrameOutcome> {
    static POOL: OnceLock<
        async_chunk_delivery::Pool<FramePoolKey, FrameJob, FrameOutcome>,
    > = OnceLock::new();
    POOL.get_or_init(|| {
        async_chunk_delivery::Pool::new(
            async_chunk_delivery::worker_count(),
            async_chunk_delivery::ASYNC_FRAME_CAP,
            run_frame_job,
        )
    })
}

/// Pre-generate and warm wire frames in `chunk_packet_cache` for a batch of
/// chunks (used by boot spawn-chunk preparation matching Vanilla
/// `MinecraftServer.prepareLevels()`).
///
/// Pass 1 generates terrain in parallel (`stream_gen`) and builds initial wire
/// frames while harvesting each chunk's `own_emitters`. Pass 2 rebuilds only
/// the subset of chunks whose 3x3 neighbours carry non-empty light emitters so
/// their cached frames include final cross-chunk block light and match the
/// `map_chunk_sig` a newly joined client computes after `seed_emitters`.
fn prewarm_chunk_frames(
    dim: DimId,
    coords: &[(i32, i32)],
    occluded: bool,
    compression: Option<usize>,
) {
    let center = coords.first().copied().unwrap_or((0, 0));
    let gen_tickets: Vec<_> = coords
        .iter()
        .filter_map(|&(cx, cz)| stream_gen::request_near(dim, cx, cz, center))
        .collect();
    for ticket in gen_tickets {
        let _ = ticket.wait();
    }
    // Settle generated leaf-distance ticks inside the pre-warmed inner chunks
    // before caching wire frames so clients receive Vanilla-settled leaf
    // distances on first send without post-boot cache invalidations.
    settle_prewarmed_leaf_ticks(dim, coords);
    let generation = current_gen_seq();
    let pass1: Vec<((i32, i32), _)> = coords
        .iter()
        .filter_map(|&(cx, cz)| {
            let plan = ChunkFramePlan {
                key: (dim, cx, cz, occluded),
                generation,
                revision: 0,
                entities: Vec::new(),
            };
            let job = FrameJob {
                plan,
                gen: GenSources::new(),
                compression,
                gen_ticket: None,
            };
            chunk_frame_pool()
                .request((dim, cx, cz, occluded, 0), job)
                .map(|t| ((cx, cz), t))
        })
        .collect();
    let mut prewarm_gen = GenSources::new();
    for ((cx, cz), ticket) in pass1 {
        if let Some(Some(outcome)) = ticket.wait_timeout(Duration::from_secs(30)) {
            let emitters = match outcome.as_ref() {
                FrameOutcome::Cached { own_emitters, .. }
                | FrameOutcome::Uncached { own_emitters, .. } => own_emitters.clone(),
            };
            prewarm_gen.insert((cx, cz), emitters);
        }
    }
    // Pass 2: only chunks with at least one non-empty emitter in their 8
    // neighbours need a relit frame; chunks without neighbour emitters already
    // have identical bytes and identical `map_chunk_sig` from Pass 1.
    let pass2: Vec<_> = coords
        .iter()
        .copied()
        .filter(|&(cx, cz)| {
            (-1..=1).any(|dx| {
                (-1..=1).any(|dz| {
                    (dx != 0 || dz != 0)
                        && prewarm_gen
                            .get(&(cx + dx, cz + dz))
                            .is_some_and(|e| !e.is_empty())
                })
            })
        })
        .filter_map(|(cx, cz)| {
            let neighbor_gen = gen_neighborhood(&prewarm_gen, cx, cz);
            let plan = ChunkFramePlan {
                key: (dim, cx, cz, occluded),
                generation,
                revision: 1,
                entities: Vec::new(),
            };
            let job = FrameJob {
                plan,
                gen: neighbor_gen,
                compression,
                gen_ticket: None,
            };
            chunk_frame_pool().request((dim, cx, cz, occluded, 1), job)
        })
        .collect();
    for ticket in pass2 {
        let _ = ticket.wait_timeout(Duration::from_secs(30));
    }
}

/// The emitter window a frame build actually reads: `map_chunk_sig` and the
/// unsettled-light fallback only ever touch the 3x3 around `(cx, cz)`, so the
/// worker's `GenSources` is that slice of the requester's map rather than the
/// whole connection-side fill.
fn gen_neighborhood(gen: &GenSources, cx: i32, cz: i32) -> GenSources {
    let mut out = GenSources::new();
    for dx in -1..=1 {
        for dz in -1..=1 {
            if let Some(emitters) = gen.get(&(cx + dx, cz + dz)) {
                out.insert((cx + dx, cz + dz), emitters.clone());
            }
        }
    }
    out
}

/// How often a chunk-delivery wait re-probes the peer socket. Vanilla removes
/// the session on `channelInactive`; the read loop can only observe EOF
/// between blocking waits, so each ticket wait slices at this cadence and
/// probes instead of parking behind a stalled generation/build lane.
const CHUNK_WAIT_PROBE: Duration = Duration::from_millis(200);

/// Run one wire operation under the client's socket mutex. The chunk pump
/// locks `client.sock` only for the duration of a single send or lookup —
/// never across chunk generation — so a tick that holds `SAVE_LOCK` and needs
/// this socket for a block-entity update cannot deadlock against a stalled
/// delivery wait (the W12 `sock → SAVE_LOCK → sock` cycle).
fn with_sock<T>(sock: &Mutex<TcpStream>, f: impl FnOnce(&mut TcpStream) -> T) -> T {
    let mut guard = sock.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard)
}

/// How `stream_chunks` reaches the peer socket. Play sessions pass the
/// client's `sock` mutex so a delivery wait never parks it; the pre-play
/// initial stream still owns its raw login socket and has no mutex to share.
enum ChunkSock<'a> {
    Locked(&'a Mutex<TcpStream>),
    Raw(&'a mut TcpStream),
}

impl ChunkSock<'_> {
    fn with<T>(&mut self, f: impl FnOnce(&mut TcpStream) -> T) -> T {
        match self {
            Self::Locked(m) => with_sock(m, f),
            Self::Raw(s) => f(s),
        }
    }
}

/// `true` while the peer socket is alive. `peek` inherits the socket's read
/// timeout, so a quiet-but-open peer answers `WouldBlock`/`TimedOut` (still
/// alive — pending bytes stay queued for the read loop), an orderly close
/// answers `Ok(0)`, and a reset or other error answers `Err`.
fn peer_socket_open(sock: &mut ChunkSock) -> bool {
    sock.with(|s| {
        let mut b = [0u8; 1];
        match s.peek(&mut b) {
            Ok(0) => false,
            Ok(_) => true,
            Err(e) => matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ),
        }
    })
}

/// Bounded `stream_gen::Ticket::wait` for the connection thread: resolves like
/// `wait`, or returns `None` when the socket closed first — the caller aborts
/// the pump so the read loop's next `RxOut::Closed` runs disconnect cleanup.
fn streamgen_wait_or_closed(sock: &mut ChunkSock, ticket: &stream_gen::Ticket) -> Option<bool> {
    loop {
        if let Some(ok) = ticket.wait_timeout(CHUNK_WAIT_PROBE) {
            return Some(ok);
        }
        if !peer_socket_open(sock) {
            return None;
        }
    }
}

/// Bounded `async_chunk_delivery::Ticket::wait` for the connection thread —
/// same contract as [`streamgen_wait_or_closed`].
fn frame_wait_or_closed(
    sock: &mut ChunkSock,
    ticket: &async_chunk_delivery::Ticket<FrameOutcome>,
) -> Option<Option<Arc<FrameOutcome>>> {
    loop {
        if let Some(done) = ticket.wait_timeout(CHUNK_WAIT_PROBE) {
            return Some(done);
        }
        if !peer_socket_open(sock) {
            return None;
        }
    }
}

/// One pending slot in the batch send order.
enum FrameSlot {
    /// The shared cache already holds the frame — write it now, ~0 ms.
    Ready(Arc<[u8]>),
    /// The build is queued on the delivery pool; wait only when this chunk's
    /// turn to send arrives.
    Pending(async_chunk_delivery::Ticket<FrameOutcome>),
    /// The pool declined (stopped or full): the inline build the pre-pool code
    /// always ran, preceded by the same streamed-generation ticket wait.
    Inline,
}

/// The async delivery arm of `stream_chunks`: cache hits write immediately,
/// misses are enqueued on the delivery pool so they build on background
/// workers, and the send loop then walks `news` in order — `0x0d`/`0x0c`
/// framing, `sent` bookkeeping, dirty-light resend inputs and sign packets all
/// identical to the synchronous arm. Returns `false` on a socket error.
#[allow(clippy::too_many_arguments)]
fn stream_chunk_frames_async(
    sock: &mut ChunkSock<'_>,
    sent: &mut std::collections::HashSet<(i32, i32)>,
    gen: &mut GenSources,
    dirty: &mut std::collections::HashSet<(i32, i32)>,
    dim: DimId,
    center: (i32, i32),
    news: &[(i32, i32)],
    compression: Option<usize>,
    occluded: bool,
    allow_generate: bool,
) -> bool {
    // Keep only one build group queued per client — the same fairness bound
    // the synchronous arm applies to `stream_gen` and `prefetch_terrain_group`:
    // enqueueing the whole batch would let one client's outer rings sit ahead
    // of every later client's initial window in the delivery pool's FIFO. The
    // group is the same `terrain_group` shape: enough lookahead that workers
    // finish the rest of the group while its first frames go out.
    let group = terrain_group(async_chunk_delivery::worker_count());
    for chunk_group in news.chunks(group.max(1)) {
        // Phase 1 — lookups and enqueues. Nothing here blocks: a cache hit is
        // an immediate `Arc`, a miss takes out the streamed-generation ticket
        // and a pool slot, both non-blocking.
        let mut slots: Vec<FrameSlot> = Vec::with_capacity(chunk_group.len());
        for &(cx, cz) in chunk_group {
            match chunk_frame_lookup(compression, gen, dim, cx, cz, occluded) {
                ChunkFrameLookup::Hit(frame) => slots.push(FrameSlot::Ready(frame)),
                ChunkFrameLookup::Miss(plan) => {
                    // Warm the generation pool whether or not the frame pool
                    // accepts the job — an `Inline` slot waits on the same
                    // ticket the worker would have.
                    let gen_ticket = allow_generate
                        .then(|| stream_gen::request_near(dim, cx, cz, center))
                        .flatten();
                    let pool_key = (dim, cx, cz, occluded, plan.revision);
                    let job = FrameJob {
                        plan: *plan,
                        gen: gen_neighborhood(gen, cx, cz),
                        compression,
                        gen_ticket,
                    };
                    match chunk_frame_pool().request(pool_key, job) {
                        Some(ticket) => slots.push(FrameSlot::Pending(ticket)),
                        None => slots.push(FrameSlot::Inline),
                    }
                }
            }
        }
        // Phase 2 — the ordered send. Chunks leave in `news` order exactly as
        // the serial path wrote them; a `Pending` slot waits on a build that
        // has been running since phase 1, so the wait is only ever for the
        // head of the line, not the whole batch.
        for ((cx, cz), slot) in chunk_group.iter().zip(slots) {
            let frame = match slot {
                FrameSlot::Ready(frame) => frame,
                FrameSlot::Inline => {
                    // `stream_gen::request` dedups by key, so this hands back
                    // the same live ticket phase 1 took out — the inline build
                    // keeps the synchronous arm's exact wait-then-build shape.
                    if allow_generate {
                        if let Some(ticket) = stream_gen::request_near(dim, *cx, *cz, center) {
                            if streamgen_wait_or_closed(sock, &ticket).is_none() {
                                return false;
                            }
                        }
                    }
                    cached_chunk_frame(compression, gen, dim, *cx, *cz, occluded)
                }
                FrameSlot::Pending(ticket) => {
                    let Some(done) = frame_wait_or_closed(sock, &ticket) else {
                        return false;
                    };
                    match done.as_deref() {
                        Some(FrameOutcome::Cached {
                            frame,
                            own_emitters,
                            compression: cached_compression,
                        }) if *cached_compression == compression => {
                            gen.insert((*cx, *cz), own_emitters.clone());
                            Arc::clone(frame)
                        }
                        Some(FrameOutcome::Uncached {
                            packet,
                            own_emitters,
                        }) => {
                            gen.insert((*cx, *cz), own_emitters.clone());
                            connection_limits::ChunkPacketCache::frame_uncached(packet, compression)
                        }
                        // A declined generation, a failed build, or a
                        // compression-mode mismatch takes the normal lookup,
                        // which hits the cache or rebuilds inline — the same
                        // path the synchronous arm runs per chunk.
                        _ => cached_chunk_frame(compression, gen, dim, *cx, *cz, occluded),
                    }
                }
            };
            if sock.with(|s| write_shared_frame_arc(s, frame)).is_err() {
                return false;
            }
            note_chunk_delivered(sock, sent, gen, dirty, dim, *cx, *cz);
        }
    }
    true
}

/// Bookkeeping after one `0x27` frame is on the wire: mark the column held,
/// collect the light-dirty neighbours the resend pass recomputes, and emit one
/// block-entity packet per sign position. Identical for both delivery arms.
fn note_chunk_delivered(
    sock: &mut ChunkSock<'_>,
    sent: &mut std::collections::HashSet<(i32, i32)>,
    gen: &mut GenSources,
    dirty: &mut std::collections::HashSet<(i32, i32)>,
    dim: DimId,
    cx: i32,
    cz: i32,
) {
    sent.insert((cx, cz));
    for n in light_dirty_for_dim(dim, gen, cx, cz) {
        dirty.insert(n);
    }
    // one block-entity packet per sign position; it carries both
    // sides' lines plus dye/glow/wax state from `sign_entity_pkt`
    let snap = signs_in_chunk(dim, cx, cz);
    let mut positions: Vec<(i32, i32, i32)> = Vec::new();
    for ((_, sx, sy, sz, _), _) in snap {
        if !positions.contains(&(sx, sy, sz)) {
            positions.push((sx, sy, sz));
        }
    }
    for (sx, sy, sz) in positions {
        let pkt = sign_entity_pkt(dim, sx, sy, sz);
        let _ = sock.with(|s| send_packet(s, 0x07, pkt));
    }
}

/// The pre-pool synchronous arm of `stream_chunks`, kept byte-for-byte for the
/// `MEGU_ASYNC_CHUNK_DELIVERY=0` escape hatch and as the documented fallback
/// shape the async arm mirrors: one terrain group of lookahead per batch, then
/// the serial per-chunk build/write loop.
#[allow(clippy::too_many_arguments)]
fn stream_chunk_frames_sync(
    sock: &mut ChunkSock<'_>,
    sent: &mut std::collections::HashSet<(i32, i32)>,
    gen: &mut GenSources,
    dirty: &mut std::collections::HashSet<(i32, i32)>,
    dim: DimId,
    center: (i32, i32),
    news: &[(i32, i32)],
    compression: Option<usize>,
    occluded: bool,
    allow_generate: bool,
) -> bool {
    // Terrain is pure per chunk, so a group of the batch is built off the lock before the
    // send loop touches it; everything after it (features, overlays, encoding) stays
    // sequential in the order the client is served. The group size is bounded so the base
    // rows in `terr_c` cannot outgrow their store.
    let mut failed = false;
    let delivery_workers = delivery_prefetch_jobs();
    let delivery_round = (delivery_workers > 1).then(crate::feature::starts_round_begin);
    if let Some(round) = delivery_round {
        let _ = worldgen::with_gen(|g| g.starts_round = Some(round));
    }
    // Keep only one terrain group queued per client. Enqueueing an entire
    // delivery batch lets an early client's outer rings sit ahead of every
    // later client's initial window in stream_gen's ordered commit lane.
    // Group-sized lookahead still overlaps terrain preparation with encoding,
    // while giving other connection threads a chance to enqueue closer chunks.
    // The terrain rows stop one section below the dimension's own ceiling: a Nether/End
    // window is 0..256 (16 sections), not the Overworld's -64..320.
    let (lo, hi) = (dim.min_y(), dim.min_y() + dim.height() - 16);
    'delivery: for chunk_group in news.chunks(terrain_group(delivery_workers)) {
        let ticket_group: Vec<Option<stream_gen::Ticket>> = if allow_generate {
            chunk_group
                .iter()
                .map(|&(cx, cz)| stream_gen::request_near(dim, cx, cz, center))
                .collect()
        } else {
            chunk_group.iter().map(|_| None).collect()
        };
        // A queued chunk carries its own terrain prefetch inside the worker job,
        // so the group prefetch only covers the chunks the pool declined.
        let uncovered: Vec<(i32, i32)> = chunk_group
            .iter()
            .zip(&ticket_group)
            .filter(|(_, t)| t.is_none())
            .map(|(&c, _)| c)
            .collect();
        let __pf = Instant::now();
        prefetch_terrain_group_dim(dim, &uncovered, lo, hi, delivery_workers, delivery_round);
        let __pfe = __pf.elapsed();
        if conn_prof() && __pfe > Duration::from_millis(50) {
            eprintln!("[conn-prof] prefetch_terrain {:?}", __pfe);
        }
        for ((cx, cz), ticket) in chunk_group.iter().zip(&ticket_group) {
            if let Some(ticket) = ticket {
                // A false wait means the worker could not generate it; the
                // frame builder's own `ensure_populated` covers that chunk
                // inline exactly as before. A closed peer aborts the batch so
                // the read loop can run disconnect cleanup.
                if streamgen_wait_or_closed(sock, ticket).is_none() {
                    failed = true;
                    break 'delivery;
                }
            }
            let __cf = Instant::now();
            let frame = cached_chunk_frame(compression, gen, dim, *cx, *cz, occluded);
            let __cfe = __cf.elapsed();
            if conn_prof() && __cfe > Duration::from_millis(50) {
                eprintln!("[conn-prof] chunk_frame ({cx},{cz}) {:?}", __cfe);
            }
            if sock.with(|s| write_shared_frame_arc(s, frame)).is_err() {
                failed = true;
                break 'delivery;
            }
            note_chunk_delivered(sock, sent, gen, dirty, dim, *cx, *cz);
        }
    }
    if let Some(round) = delivery_round {
        let _ = worldgen::with_gen(|g| g.starts_round = None);
        crate::feature::starts_round_end(round);
    }
    !failed
}

/// `ChunkMap.move`'s `ClientboundSetChunkCacheCenterPacket` (`0x54`): vanilla
/// announces the section the player landed on, once per section change — a
/// view-radius change (`set_chunk_cache_radius`, `0x55`) or a repeated pass for
/// a centre already on the wire emits nothing. The per-connection record on
/// [`PlayWireState`] is what makes "already announced" answerable across the
/// join burst, the raw pre-play stream and the per-tick pump, instead of each
/// call site re-deriving it from the previous window.
///
/// Returns `false` only when the socket rejected the frame; `true` covers both
/// "sent now" and "this connection already knows that centre".
fn announce_chunk_cache_center(sock: &mut ChunkSock<'_>, center: (i32, i32)) -> bool {
    let known = sock.with(|s| with_play_wire(s, |play| play.chunk_center == Some(center)))
        == Some(true);
    if known {
        return true;
    }
    let mut vp = Vec::new();
    write_varint(&mut vp, i64::from(center.0));
    write_varint(&mut vp, i64::from(center.1));
    // One lock order per write: socket first, then the wire state (the same
    // order the window bookkeeping above already takes). The centre is
    // recorded only after the frame is accepted, so a failed write leaves the
    // announcement pending for the retry pass.
    sock.with(|s| {
        if send_packet(s, 0x54, vp).is_err() {
            return false;
        }
        let _ = with_play_wire(s, |play| play.chunk_center = Some(center));
        true
    })
}

#[allow(clippy::too_many_arguments)]
fn stream_chunks(
    sock: &mut ChunkSock<'_>,
    sent: &mut std::collections::HashSet<(i32, i32)>,
    gen: &mut GenSources,
    ack: &mut ChunkFeedback,
    dim: DimId,
    window: ChunkWindow,
    // the centre is announced when the window moves (spawn, view request,
    // player crossing a chunk) - not on every batch, or a client pacing its own
    // batches would see the centre move while nothing did
    announce_center: bool,
    // The first batch is sent before the shared Play writer has been registered.
    initial_delivery: Option<&mut connection_limits::ChunkDelivery>,
    // Anti-xray lane for this player: `true` masks deep sections to solid host
    // rock for a surface player, `false` sends the real chunk. Decided by
    // `update_underground_lane` before the stream, never per chunk.
    occluded: bool,
    // `spectatorsGenerateChunks`: `false` while a spectator streams under the
    // rule switched off — only chunks already generated may enter the batch,
    // so the stream never tickets fresh worldgen on their behalf.
    allow_generate: bool,
) {
    let tick = TICK_IDX.load(Ordering::Relaxed);
    // This is the synchronous arm — the pre-play initial stream on the raw
    // login socket, where the caller waits on builds inline. Pending is fed
    // with every admissible unsent chunk and selection runs the same vanilla
    // `PlayerChunkSender` machine the per-tick play pass drives.
    let previous = if let Some(delivery) = initial_delivery {
        delivery.note_window(window)
    } else {
        sock.with(|s| with_play_wire(s, |play| play.chunk_delivery.note_window(window)))
            .flatten()
    };
    ack.retain_pending(|c| window.contains(c) && !sent.contains(&c));
    for c in window.unsent(sent) {
        if allow_generate || spectator_chunk_allowed(dim, c.0, c.1) {
            ack.mark_pending(c);
        }
    }
    let news: Vec<(i32, i32)> = ack
        .select_batch(window.center, tick, |_| Some(()))
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    let news = if allow_generate {
        news
    } else {
        news.into_iter()
            .filter(|&(cx, cz)| spectator_chunk_allowed(dim, cx, cz))
            .collect::<Vec<_>>()
    };
    // MEGA-W2 §3.1 VelocityViewGovernor: under mod-suite the governor orders
    // this tick's batch — for a fast-moving player (window centre advancing
    // ≥ a chunk between streams ≈ elytra speed) the dead-ahead chunks send
    // first. The batch set itself is unchanged; only send order shifts.
    #[cfg(feature = "mod-suite")]
    let news = {
        let (vx, vz) = previous
            .map(|p| {
                (
                    (window.center.0 - p.center.0) as f32 * 16.0,
                    (window.center.1 - p.center.1) as f32 * 16.0,
                )
            })
            .unwrap_or((0.0, 0.0));
        let plan = live_plan_velocity_chunks(
            window.radius.clamp(0, 32) as u8,
            window.center.0,
            window.center.1,
            vx,
            vz,
            1.0,
            news.len(),
        );
        let mut rank: HashMap<(i32, i32), usize> = HashMap::with_capacity(plan.len());
        for (i, c) in plan.into_iter().enumerate() {
            rank.insert(c, i);
        }
        let mut n = news;
        n.sort_by_key(|c| rank.get(c).copied().unwrap_or(usize::MAX));
        n
    };
    // chunks leaving the window get an explicit unload — vanilla keeps
    // client memory bounded and the set now means exactly "chunks the
    // client holds" (updates must only target holders).
    for c in window.leaving(previous, sent) {
        let mut p = Vec::with_capacity(8);
        p.extend_from_slice(&c.1.to_be_bytes()); // wire order: chunkZ, chunkX
        p.extend_from_slice(&c.0.to_be_bytes());
        if sock.with(|s| send_packet(s, 0x21, p)).is_err() {
            return;
        }
        sent.remove(&c);
        gen.remove(&c);
    }
    // Defense-in-depth bound: `sent` may never hold more than one window
    // bounding box. The prune above already enforces it exactly; this retain
    // is the explicit invariant against any path that could insert outside
    // the window without pruning.
    if sent.len() > sent_chunks_bound(window.radius) {
        sent.retain(|&c| window.contains(c));
    }
    // The centre update is not part of a batch, but it is the answer a view
    // request waits for even when nothing new is to be sent. The window moving
    // is the trigger; whether the client still needs the frame is decided by
    // the per-connection record, so a pass for the centre the join burst
    // already announced sends nothing (radius-only changes use 0x55).
    if (announce_center || previous.is_some_and(|old| old.center != window.center))
        && !announce_chunk_cache_center(sock, window.center)
    {
        return;
    }
    if news.is_empty() {
        return;
    }
    let batch = news.len();
    if sock.with(|s| send_packet(s, 0x0d, vec![])).is_err() {
        return;
    }
    let mut dirty: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
    let compression = sock.with(|s| socket_compression(s));
    // Seed `gen` from already-cached frames (including the 1-chunk halo around
    // `news` warmed at boot or by peer joins) before lookup so initial join
    // hits Pass-2 pre-lit frames with full 3x3 cross-chunk block light.
    chunk_packet_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .seed_emitters(current_gen_seq(), dim, occluded, &news, gen);
    // The default arm builds misses on the bounded async delivery pool: cache
    // hits write immediately, misses build on background workers while earlier
    // frames go out, and the send loop only waits on the chunk it is about to
    // write. `MEGU_ASYNC_CHUNK_DELIVERY=0` restores the fully synchronous loop
    // for deterministic tests and serial CPU comparisons.
    let delivered = if async_chunk_delivery::enabled() {
        stream_chunk_frames_async(
            sock,
            sent,
            gen,
            &mut dirty,
            dim,
            window.center,
            &news,
            compression,
            occluded,
            allow_generate,
        )
    } else {
        stream_chunk_frames_sync(
            sock,
            sent,
            gen,
            &mut dirty,
            dim,
            window.center,
            &news,
            compression,
            occluded,
            allow_generate,
        )
    };
    if !delivered {
        return;
    }
    // A neighbour lit before this batch could not see the emitters generated now, so its light is
    // recomputed and re-sent. `light_dirty_for` limits this to held chunks a new emitter can
    // actually reach, and the set deduplicates the chunks several new neighbours all touch.
    for (cx, cz) in dirty {
        if !sent.contains(&(cx, cz)) {
            continue;
        }
        let __t = chunkprof::enabled().then(std::time::Instant::now);
        let pkt = update_light_packet_lane(
            dim,
            cx,
            cz,
            gen,
            occluded
                .then(|| underground_occlude_ceil(dim, cx, cz))
                .flatten(),
        );
        if let Some(t) = __t {
            use std::sync::atomic::Ordering;
            chunkprof::add(&chunkprof::RE_LIGHT, t);
            chunkprof::RE_LIGHT_N.fetch_add(1, Ordering::Relaxed);
        }
        if sock.with(|s| send_packet(s, 0x2a, pkt)).is_err() {
            return;
        }
    }
    if sock.with(|s| send_packet(s, 0x0c, encode_chunk_batch_finished(batch))).is_ok() {
        ack.sent_batch(Instant::now(), batch);
    }
}

/// S2C `0x0c` Chunk Batch Finished body: the number of chunk columns the batch
/// carried, one VarInt — the count `ChunkBatchReceived`'s ack flow pairs with.
fn encode_chunk_batch_finished(batch: usize) -> Vec<u8> {
    let mut bf = Vec::new();
    write_varint(&mut bf, batch as i64);
    bf
}

// ---------- PARITY-58-C2S: remaining protocol-767 C2S play packets ----------

/// A bounds-checked cursor over one C2S body. Same contract as `P3bReader`
/// (every read fails closed on truncation) plus the VarLong `set_structure_block`
/// carries — the reader lives here so it cannot drift from the decoders.
struct C2sReader<'a> {
    data: &'a [u8],
    p: usize,
}
impl<'a> C2sReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        C2sReader { data, p: 0 }
    }
    fn done(&self) -> bool {
        self.p == self.data.len()
    }
    fn byte(&mut self) -> Option<u8> {
        let b = *self.data.get(self.p)?;
        self.p += 1;
        Some(b)
    }
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let body = self.data.get(self.p..self.p.checked_add(n)?)?;
        self.p += n;
        Some(body)
    }
    /// Java `readVarInt`: LEB128, at most five payload bytes, u32 envelope.
    fn varint(&mut self) -> Option<i64> {
        let (v, used) = megu_core::varint::read_varint_i32(&self.data[self.p..]).ok()?;
        self.p += used;
        // Vanilla `readVarInt` yields a signed int; sign-extending keeps
        // negative priorities/offsets negative instead of decoding them as
        // their u32 image.
        Some(i64::from(v))
    }
    /// Java `readVarLong`: same LEB128 body, up to ten payload bytes.
    fn varlong(&mut self) -> Option<i64> {
        let (v, used) = megu_core::varint::read_varlong_i64(&self.data[self.p..]).ok()?;
        self.p += used;
        Some(v)
    }
    /// `FriendlyByteBuf.readUtf(max)`: VarInt length bounded at `max * 4`
    /// bytes, then at most `max` decoded chars of strict UTF-8.
    fn utf(&mut self, max: usize) -> Option<String> {
        let len = self.varint()?;
        if !(0..=max as i64 * 4).contains(&len) {
            return None;
        }
        let body = self.data.get(self.p..self.p.checked_add(len as usize)?)?;
        self.p += len as usize;
        let s = std::str::from_utf8(body).ok()?;
        if s.chars().count() > max {
            return None;
        }
        Some(s.to_owned())
    }
}

/// `ServerboundChatAckPacket` bookkeeping: the offset count the client has
/// acknowledged on top of its last-seen window. A monotone counter, never a
/// trusted index into a buffer, so a hostile offset cannot rewind it.
fn chat_ack_offsets() -> &'static Mutex<HashMap<i32, i64>> {
    static OFFSETS: OnceLock<Mutex<HashMap<i32, i64>>> = OnceLock::new();
    OFFSETS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `ServerboundCookieResponsePacket` payloads per connection, keyed by cookie
/// identifier. `ClientboundStoreCookiePacket` state lives here until the
/// connection drops.
type ClientCookies = HashMap<i32, HashMap<String, Option<Vec<u8>>>>;

const COOKIE_KEY_MAX: usize = 256;
const COOKIE_MAX_PER_PLAYER: usize = 16;

fn client_cookies() -> &'static Mutex<ClientCookies> {
    static COOKIES: OnceLock<Mutex<ClientCookies>> =
        OnceLock::new();
    COOKIES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Pending `cookie_request` keys issued by the server per connection (`eid`).
/// Unsolicited `cookie_response` (`0x11`) packets are dropped without allocating
/// into `client_cookies()`.
fn pending_cookie_requests() -> &'static Mutex<HashMap<i32, HashSet<String>>> {
    static PENDING: OnceLock<Mutex<HashMap<i32, HashSet<String>>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn note_pending_cookie_request(eid: i32, key: &str) {
    if key.is_empty() || key.len() > COOKIE_KEY_MAX {
        return;
    }
    let mut map = pending_cookie_requests()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let set = map.entry(eid).or_default();
    if set.len() < COOKIE_MAX_PER_PLAYER {
        set.insert(key.to_owned());
    }
}

fn take_pending_cookie_request(eid: i32, key: &str) -> bool {
    let mut map = pending_cookie_requests()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(set) = map.get_mut(&eid) else {
        return false;
    };
    let removed = set.remove(key);
    if set.is_empty() {
        map.remove(&eid);
    }
    removed
}

/// Last observed XP level per player `eid` for emitting vanilla
/// `entity.player.levelup` every 5 levels.
fn player_last_xp_levels() -> &'static Mutex<HashMap<i32, i32>> {
    static LEVELS: OnceLock<Mutex<HashMap<i32, i32>>> = OnceLock::new();
    LEVELS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn maybe_play_player_levelup_sound(me: &Client, old_level: i32, new_level: i32) {
    player_last_xp_levels()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(me.eid, new_level);
    if new_level > old_level && new_level > 0 && (old_level / 5) < (new_level / 5) {
        let dim = *me.dim.lock().unwrap_or_else(|e| e.into_inner());
        let (px, py, pz, ..) = *me.pos.lock().unwrap_or_else(|e| e.into_inner());
        let volume = (new_level.min(30) as f32 / 30.0) * 0.75;
        play_world_sound(
            dim,
            "entity.player.levelup",
            SOUND_SOURCE_PLAYERS,
            px,
            py,
            pz,
            volume,
            1.0,
        );
    }
}

fn player_levelup_sound_tick(cls: &[Arc<Client>]) {
    let sessions = player_mechanism_sessions()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut leveled = Vec::new();
    {
        let mut last = player_last_xp_levels()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for c in cls {
            let Some(session) = sessions.get(&c.eid) else {
                continue;
            };
            let now = session.xp_bar.0;
            let prev = last.insert(c.eid, now);
            if let Some(old) = prev {
                if now > old && now > 0 && (old / 5) < (now / 5) {
                    leveled.push((Arc::clone(c), now));
                }
            }
        }
    }
    drop(sessions);
    for (c, new_level) in leveled {
        let dim = *c.dim.lock().unwrap_or_else(|e| e.into_inner());
        let (px, py, pz, ..) = *c.pos.lock().unwrap_or_else(|e| e.into_inner());
        let volume = (new_level.min(30) as f32 / 30.0) * 0.75;
        play_world_sound(
            dim,
            "entity.player.levelup",
            SOUND_SOURCE_PLAYERS,
            px,
            py,
            pz,
            volume,
            1.0,
        );
    }
}

/// `ServerboundDebugSampleSubscriptionPacket` subscribers: entity id -> sample
/// type (`0 = TICK_TIME`, the only `DebugSubscription` vanilla 1.21.1 defines).
/// OP>=2 gated at packet intake.
fn debug_sample_subscribers() -> &'static Mutex<HashMap<i32, i64>> {
    static SUBS: OnceLock<Mutex<HashMap<i32, i64>>> = OnceLock::new();
    SUBS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `ServerboundPongPacket` ids — the latest `ClientboundPingPacket` round-trip
/// each connection answered, kept for the latency ledger.
fn last_client_pongs() -> &'static Mutex<HashMap<i32, i32>> {
    static PONGS: OnceLock<Mutex<HashMap<i32, i32>>> = OnceLock::new();
    PONGS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The flying bit `ServerboundPlayerAbilitiesPacket` last set on a connection
/// that holds `mayfly`. Survival requests are refused before they reach it.
fn client_abilities_flying() -> &'static Mutex<HashMap<i32, bool>> {
    static FLYING: OnceLock<Mutex<HashMap<i32, bool>>> = OnceLock::new();
    FLYING.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `ServerboundSeenAdvancementsPacket` state: `(action, opened tab)` where
/// action `0 = OpenedTab` carries the tab identifier, `1 = ClosedScreen` none.
type SeenAdvancementState = HashMap<i32, (i64, Option<String>)>;

fn seen_advancement_state() -> &'static Mutex<SeenAdvancementState> {
    static SEEN: OnceLock<Mutex<SeenAdvancementState>> = OnceLock::new();
    SEEN.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `ServerboundConfigurationAcknowledgedPacket` arrivals — the client finished
/// the optional mid-play reconfigure exchange.
fn reconfigure_acked() -> &'static Mutex<HashSet<i32>> {
    static ACKED: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
    ACKED.get_or_init(|| Mutex::new(HashSet::new()))
}

/// `JigsawBlockEntity.JointType` ordinals and their wire spelling. The enum is
/// `ROLLABLE("rollable") = 0`, `ALIGNED("aligned") = 1` in the pinned 1.21.1
/// server jar (`dri$a.<clinit>`), and the packet's decoder answers `ALIGNED`
/// for a name it cannot match.
const JIGSAW_JOINT_ROLLABLE: &str = "rollable";
/// The `toString()` spelling `JigsawBlockEntity.saveAdditional` stores for the
/// two joints, which `loadAdditional`'s `valueOf` reads back.
const JIGSAW_JOINT_ROLLABLE_TAG: &str = "ROLLABLE";
const JIGSAW_JOINT_ALIGNED_TAG: &str = "ALIGNED";

/// `StructureBlockEntity.MAX_OFFSET` and `MAX_SIZE` (`drx.a`/`drx.b` in the
/// pinned 1.21.1 server jar, both 48). The packet's decode constructor clamps
/// the offset into `-MAX_OFFSET..=MAX_OFFSET` and the size into
/// `0..=MAX_SIZE` instead of refusing the packet, so the box a client sends
/// outside those bounds is the boundary box vanilla applies.
const STRUCTURE_BLOCK_MAX_OFFSET: i32 = 48;
const STRUCTURE_BLOCK_MAX_SIZE: i32 = 48;

/// `Mth.clamp(readByte(), -MAX_OFFSET, MAX_OFFSET)` for one offset axis.
fn structure_offset_byte(b: u8) -> i32 {
    i32::from(b as i8).clamp(-STRUCTURE_BLOCK_MAX_OFFSET, STRUCTURE_BLOCK_MAX_OFFSET)
}

/// `Mth.clamp(readByte(), 0, MAX_SIZE)` for one size axis: a negative byte is
/// the empty box, not a refusal.
fn structure_size_byte(b: u8) -> i32 {
    i32::from(b as i8).clamp(0, STRUCTURE_BLOCK_MAX_SIZE)
}

/// One `set_jigsaw_block` body's fields. The apply half writes them into the
/// cell's `JigsawBlock` live block entity, which owns the payload from there.
#[derive(Clone)]
struct JigsawBlockUpdate {
    name: String,
    target: String,
    pool: String,
    final_state: String,
    /// `JigsawBlockEntity.JointType`: `0 = rollable`, `1 = aligned`.
    joint: u8,
    selection_priority: i64,
    placement_priority: i64,
}
/// One `set_structure_block` body's fields. The apply half writes them into the
/// cell's `StructureBlock` live block entity, which owns the payload from there.
#[derive(Clone)]
struct StructureBlockUpdate {
    action: i64,
    mode: i64,
    name: String,
    offset: (i32, i32, i32),
    size: (i32, i32, i32),
    mirror: i64,
    rotation: i64,
    data: String,
    /// `StructureBlockEntity` integrity float, clamped to `0.0..=1.0` like
    /// vanilla `ServerboundSetStructureBlockPacket`'s `Mth.clamp`.
    integrity: f32,
    seed: i64,
    flags: u8,
}
/// `jigsaw_generate` requests an OP+creative client sent, keyed by the jigsaw
/// block position: `(levels, keep_jigsaws)`.
fn jigsaw_generate_requests() -> &'static Mutex<HashMap<DimBlockPos, (i64, bool)>> {
    static REQUESTS: OnceLock<Mutex<HashMap<DimBlockPos, (i64, bool)>>> = OnceLock::new();
    REQUESTS.get_or_init(|| Mutex::new(HashMap::new()))
}

// --- fail-closed decoders ----------------------------------------------------

/// `block_entity_tag_query` (C2S 0x01): VarInt transaction id + packed
/// `BlockPos`. The OP>=2 gate lives in the caller.
fn decode_block_entity_tag_query(body: &[u8]) -> Option<(i32, (i32, i32, i32))> {
    let mut r = C2sReader::new(body);
    let tx_id = i32::try_from(r.varint()?).ok()?;
    let pos = decode_block_pos(r.bytes(8)?)?;
    if !r.done() {
        return None;
    }
    Some((tx_id, pos))
}

/// `chat_ack` (C2S 0x03): the `LastSeenMessages.Update` offset VarInt —
/// negative values and trailing bytes both fail closed.
fn decode_chat_ack(body: &[u8]) -> Option<i64> {
    let mut r = C2sReader::new(body);
    let offset = r.varint()?;
    if !r.done() || offset < 0 {
        return None;
    }
    Some(offset)
}

/// `chat_session_update` (C2S 0x07): session UUID, expiry i64, then the
/// `ProfilePublicKey` — key bytes and signature bytes, each VarInt-prefixed
/// and capped at one vanilla key's generous bound.
///
/// Vanilla keeps the decoded `PlayerChatSession` on the player and validates
/// later chat signatures against its key. Megu has no signature-verification
/// lane to hand a stored session to, so the body is bounds-checked and dropped
/// rather than parked in a store nothing reads: the connection still refuses an
/// oversized key or trailing bytes exactly where vanilla's reads would.
const CHAT_SESSION_MATERIAL_MAX: i64 = 4096;
fn decode_chat_session_update(body: &[u8]) -> Option<()> {
    let mut r = C2sReader::new(body);
    r.bytes(16)?; // session UUID
    r.bytes(8)?; // expiry, `readLong`
    for _ in 0..2 {
        let len = r.varint()?;
        if !(0..=CHAT_SESSION_MATERIAL_MAX).contains(&len) {
            return None;
        }
        r.bytes(len as usize)?;
    }
    if !r.done() {
        return None;
    }
    Some(())
}

/// `container_slot_state_changed` (C2S 0x10): crafter grid slot, window id,
/// new disabled state — vanilla only honours the 3x3 grid (`0..9`).
fn decode_container_slot_state(body: &[u8]) -> Option<(i64, i64, bool)> {
    let mut r = C2sReader::new(body);
    let slot_id = r.varint()?;
    let window_id = r.varint()?;
    let new_state = match r.byte()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    if !r.done() || !(0..9).contains(&slot_id) {
        return None;
    }
    Some((slot_id, window_id, new_state))
}

/// `cookie_response` (C2S 0x11): cookie identifier + optional payload capped
/// at vanilla `SharedConstants.MAX_COOKIE_PAYLOAD_SIZE` (5 KiB).
const COOKIE_PAYLOAD_MAX: i64 = 5120;
fn decode_cookie_response(body: &[u8]) -> Option<(String, Option<Vec<u8>>)> {
    let mut r = C2sReader::new(body);
    let key = r.utf(COOKIE_KEY_MAX)?;
    if key.is_empty() || key.len() > COOKIE_KEY_MAX {
        return None;
    }
    let payload = match r.byte()? {
        0 => None,
        1 => {
            let len = r.varint()?;
            if !(0..=COOKIE_PAYLOAD_MAX).contains(&len) {
                return None;
            }
            Some(r.bytes(len as usize)?.to_vec())
        }
        _ => return None,
    };
    if !r.done() {
        return None;
    }
    Some((key, payload))
}

/// `debug_sample_subscription` (C2S 0x13): the `DebugSubscription` VarInt —
/// only `0` (`TICK_TIME`) exists in 767.
fn decode_debug_sample_subscription(body: &[u8]) -> Option<i64> {
    let mut r = C2sReader::new(body);
    let sample_type = r.varint()?;
    if !r.done() || sample_type != 0 {
        return None;
    }
    Some(sample_type)
}

/// `edit_book` (C2S 0x14) bounded exactly like `ServerboundEditBookPacket`:
/// slot `0..=40`, at most 100 pages of at most 1024 chars each, an optional
/// title of at most 32 chars.
const EDIT_BOOK_MAX_PAGES: i64 = 100;
const EDIT_BOOK_MAX_PAGE_CHARS: usize = 1024;
const EDIT_BOOK_MAX_TITLE_CHARS: usize = 32;

fn strip_book_formatting(input: &str, allow_newlines: bool) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        let code = c as u32;
        if (code < 0x20 && !(allow_newlines && c == '\n')) || (0x7f..=0x9f).contains(&code) {
            continue;
        }
        if c == '§' {
            if chars.peek().is_some_and(|n| ac_is_format_code(*n)) {
                chars.next();
            }
            continue;
        }
        out.push(c);
    }
    out
}

struct EditBookUpdate {
    slot: i64,
    pages: Vec<String>,
    title: Option<String>,
}
fn decode_edit_book(body: &[u8]) -> Option<EditBookUpdate> {
    let mut r = C2sReader::new(body);
    let slot = r.varint()?;
    if !(0..=40).contains(&slot) {
        return None;
    }
    let count = r.varint()?;
    if !(0..=EDIT_BOOK_MAX_PAGES).contains(&count) {
        return None;
    }
    let mut pages = Vec::with_capacity(count as usize);
    for _ in 0..count {
        pages.push(strip_book_formatting(&r.utf(EDIT_BOOK_MAX_PAGE_CHARS)?, true));
    }
    let title = match r.byte()? {
        0 => None,
        1 => Some(strip_book_formatting(&r.utf(EDIT_BOOK_MAX_TITLE_CHARS)?, false)),
        _ => return None,
    };
    if !r.done() {
        return None;
    }
    Some(EditBookUpdate { slot, pages, title })
}

/// `entity_tag_query` (C2S 0x15): transaction VarInt + entity id VarInt.
fn decode_entity_tag_query(body: &[u8]) -> Option<(i32, i32)> {
    let mut r = C2sReader::new(body);
    let tx_id = i32::try_from(r.varint()?).ok()?;
    let entity_id = i32::try_from(r.varint()?).ok()?;
    if !r.done() {
        return None;
    }
    Some((tx_id, entity_id))
}

/// `jigsaw_generate` (C2S 0x17): packed `BlockPos`, VarInt levels bounded by
/// vanilla `JigsawStructure.MAX_DEPTH` (20), keep-jigsaws bool.
fn decode_jigsaw_generate(body: &[u8]) -> Option<((i32, i32, i32), i64, bool)> {
    let mut r = C2sReader::new(body);
    let pos = decode_block_pos(r.bytes(8)?)?;
    let levels = r.varint()?;
    let keep_jigsaws = match r.byte()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    if !r.done() || !(0..=20).contains(&levels) {
        return None;
    }
    Some((pos, levels, keep_jigsaws))
}

/// `lock_difficulty` (C2S 0x19): exactly one boolean byte.
fn decode_lock_difficulty(body: &[u8]) -> Option<bool> {
    match body {
        [0] => Some(false),
        [1] => Some(true),
        _ => None,
    }
}

/// `ping_request` (C2S 0x21): exactly one i64 payload the client mirrors back.
fn decode_ping_request(body: &[u8]) -> Option<i64> {
    Some(i64::from_be_bytes(body.try_into().ok()?))
}

/// `player_abilities` (C2S 0x23): exactly one flags byte — only bit 0x02
/// (flying) is meaningful on the server.
fn decode_player_abilities(body: &[u8]) -> Option<u8> {
    match *body {
        [flags] => Some(flags),
        _ => None,
    }
}

/// `pong` (C2S 0x27): exactly one i32 id answering `ClientboundPingPacket`.
fn decode_pong(body: &[u8]) -> Option<i32> {
    Some(i32::from_be_bytes(body.try_into().ok()?))
}

/// `seen_advancements` (C2S 0x2c): action VarInt (`0 = OpenedTab`,
/// `1 = ClosedScreen`); the tab `Identifier` exists only for `OpenedTab`.
fn decode_seen_advancements(body: &[u8]) -> Option<(i64, Option<String>)> {
    let mut r = C2sReader::new(body);
    match r.varint()? {
        0 => {
            let tab = r.utf(32767)?;
            if !r.done() {
                return None;
            }
            Some((0, Some(tab)))
        }
        1 => {
            if r.done() {
                Some((1, None))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `set_jigsaw_block` (C2S 0x33): position + the `JigsawBlockEntity` fields the
/// editor round-trips — name/target/pool/final-state, `joint` enum and the two
/// priority VarInts.
///
/// Vanilla `ServerboundSetJigsawBlockPacket`'s decode constructor reads, in
/// order, `FriendlyByteBuf.readBlockPos`, three `readResourceLocation`
/// (`readUtf(32767)` through `ResourceLocation.parse`, which throws on a
/// malformed identifier), `readUtf(32767)` for `finalState`, `readUtf(32767)`
/// mapped through `JointType.byName(...).orElse(JointType.ALIGNED)` — an
/// unknown joint name is **not** refused, it decodes as `ALIGNED` — then two
/// `readVarInt` priorities (`selectionPriority`, then `placementPriority`).
fn decode_set_jigsaw_block(body: &[u8]) -> Option<((i32, i32, i32), JigsawBlockUpdate)> {
    let mut r = C2sReader::new(body);
    let pos = decode_block_pos(r.bytes(8)?)?;
    let name = decode_resource_location(&mut r)?;
    let target = decode_resource_location(&mut r)?;
    let pool = decode_resource_location(&mut r)?;
    let final_state = r.utf(32767)?;
    // `JigsawBlockEntity.JointType`: `ROLLABLE` at ordinal 0 and `ALIGNED` at
    // ordinal 1; `dri$a.a("...")` matches the `toString` name, so the wire
    // spelling is lowercase and anything else falls to the `ALIGNED` default.
    let joint = match r.utf(32767)?.as_str() {
        JIGSAW_JOINT_ROLLABLE => 0u8,
        _ => 1u8,
    };
    let selection_priority = r.varint()?;
    let placement_priority = r.varint()?;
    if !r.done() {
        return None;
    }
    Some((
        pos,
        JigsawBlockUpdate {
            name,
            target,
            pool,
            final_state,
            joint,
            selection_priority,
            placement_priority,
        },
    ))
}

/// `FriendlyByteBuf.readResourceLocation` (`vw.q()`): `readUtf(32767)` followed
/// by `ResourceLocation.parse`, which throws on an identifier the grammar
/// rejects. The parse rules are the same ones `brigadier_wire` already carries,
/// so a body carrying `"NOT A NAME"` fails closed here exactly where vanilla
/// drops the connection.
fn decode_resource_location(r: &mut C2sReader<'_>) -> Option<String> {
    let raw = r.utf(32767)?;
    if crate::brigadier_wire::ResourceLocation::parse(&raw).is_err() {
        return None;
    }
    Some(raw)
}

/// `set_structure_block` (C2S 0x34): `UpdateType`, `StructureMode`, name, the
/// `i8` offset/size box vanilla clamps to 48 cells, `Mirror`, `Rotation`,
/// metadata, the integrity float, VarLong seed and the flags byte.
///
/// Vanilla `ServerboundSetStructureBlockPacket`'s decode constructor reads
/// `readBlockPos`, `readEnum(UpdateType)`, `readEnum(StructureMode)`,
/// `readUtf(32767)` for the name, three `readByte` through
/// `Mth.clamp(b, -MAX_OFFSET, MAX_OFFSET)` (`StructureBlockEntity.MAX_OFFSET`
/// is 48) for the offset, three `readByte` through `Mth.clamp(b, 0, MAX_SIZE)`
/// (48) for the size, `readEnum(Mirror)`, `readEnum(Rotation)`, `readUtf(128)`
/// for the metadata, `Mth.clamp(readFloat, 0.0F, 1.0F)` for the integrity,
/// `readVarLong` for the seed and one raw byte of flags (`0x01`
/// ignoreEntities, `0x02` showAir, `0x04` showBoundingBox). The two clamps are
/// **accepting** not refusing: a byte outside the box is pulled into it, so a
/// decoder that rejects the packet drops an edit vanilla applies. The enums are
/// the opposite — `readEnum` indexes `values()`, so an out-of-range ordinal
/// throws, which is the fail-closed arm kept here.
fn decode_set_structure_block(body: &[u8]) -> Option<((i32, i32, i32), StructureBlockUpdate)> {
    let mut r = C2sReader::new(body);
    let pos = decode_block_pos(r.bytes(8)?)?;
    let action = r.varint()?;
    let mode = r.varint()?;
    if !(0..=3).contains(&action) || !(0..=3).contains(&mode) {
        return None;
    }
    let name = r.utf(32767)?;
    let offset = (
        structure_offset_byte(r.byte()?),
        structure_offset_byte(r.byte()?),
        structure_offset_byte(r.byte()?),
    );
    let size = (
        structure_size_byte(r.byte()?),
        structure_size_byte(r.byte()?),
        structure_size_byte(r.byte()?),
    );
    let mirror = r.varint()?;
    let rotation = r.varint()?;
    if !(0..=2).contains(&mirror) || !(0..=3).contains(&rotation) {
        return None;
    }
    let data = r.utf(128)?;
    let integrity = f32::from_be_bytes(r.bytes(4)?.try_into().ok()?).clamp(0.0, 1.0);
    let seed = r.varlong()?;
    let flags = r.byte()?;
    if !r.done() {
        return None;
    }
    Some((
        pos,
        StructureBlockUpdate {
            action,
            mode,
            name,
            offset,
            size,
            mirror,
            rotation,
            data,
            integrity,
            seed,
            flags,
        },
    ))
}

/// `teleport_to_entity` (C2S 0x37): a bare 16-byte entity UUID.
fn decode_teleport_to_entity(body: &[u8]) -> Option<[u8; 16]> {
    body.try_into().ok()
}

// --- shared apply helpers ----------------------------------------------------

/// The `Player.canUseGameMasterBlocks` shape every gamemaster packet in this
/// section shares: `hasPermissions(2)` plus creative mode.
fn sender_gamemaster_permitted(me: &Client) -> bool {
    client_permission_level(me) >= 2
        && *me.gm.lock().unwrap_or_else(|e| e.into_inner()) == 1
}

/// `BuiltInRegistries.BLOCK_ENTITY_TYPE` names of the two blocks whose editor
/// packets this section owns. The packet handlers ask the pinned
/// `block_entity_facts` table which type the cell's state carries, because
/// vanilla's gate is `level.getBlockEntity(pos) instanceof JigsawBlockEntity`
/// (and `StructureBlockEntity` for the sibling arm) — an edit aimed at any
/// other cell changes nothing.
const JIGSAW_BLOCK_ENTITY_TYPE: &str = "minecraft:jigsaw";
const STRUCTURE_BLOCK_ENTITY_TYPE: &str = "minecraft:structure_block";

/// Whether the block at `(dim, x, y, z)` carries the block entity type `name`
/// — vanilla's `instanceof` arm of `handleSetJigsawBlock` /
/// `handleSetStructureBlock`.
///
/// The type comes from the `block_entity_facts` pack (`state_entry` is the
/// same `BLOCK_ENTITY_TYPE` id `ClientboundLevelChunkPacketData` writes), not
/// from a list of block names. A checkout without the generated pack can only
/// read the registry name, and that answer is the state's own name rather than
/// a silent "yes"; for both families the block name and the block entity type
/// name are the same identifier.
fn block_cell_carries_block_entity(dim: DimId, (x, y, z): BlockPos, name: &str) -> bool {
    let state = block_at_dim(dim, x, y, z);
    let Some(facts) = crate::block_registry::block_entity_facts() else {
        let Some(reg) = breg() else {
            return false;
        };
        let block = reg.canonical_state(state);
        let block = block
            .split_once('[')
            .map_or(block.as_str(), |(block, _)| block);
        return block == name;
    };
    matches!(
        (facts.type_id_of(name), facts.state_entry(state)),
        (Some(wanted), Some((cell, _))) if wanted == cell
    )
}

/// `ServerGamePacketListenerImpl.handleSetJigsawBlock`: after the
/// `canUseGameMasterBlocks` gate the handler writes the seven
/// `JigsawBlockEntity` fields into the block entity at the packet's position,
/// calls `setChanged()` and `level.sendBlockUpdated(pos, state, state, 3)`.
///
/// The `instanceof JigsawBlockEntity` arm is the type gate; the fields the
/// packet carries land in the cell's `JigsawBlock` live block entity, which is
/// the owner the block-entity packet, the tag query and the save read back. The
/// `SetBlock` notification is the block-update fanout vanilla's
/// `sendBlockUpdated` performs — it is a state echo (the state did not change)
/// that tells every viewer of the chunk the block entity was rewritten.
fn apply_set_jigsaw_block(
    dim: DimId,
    pos: BlockPos,
    update: JigsawBlockUpdate,
) -> bool {
    if !block_cell_carries_block_entity(dim, pos, JIGSAW_BLOCK_ENTITY_TYPE) {
        return false;
    }
    let key = (dim, pos.0, pos.1, pos.2);
    store_edited_block_entity(key, JIGSAW_BLOCK_ENTITY_TYPE, jigsaw_block_payload(&update));
    let state = block_at_dim(dim, pos.0, pos.1, pos.2);
    broadcast_block_update_dim(&client_snapshot(), dim, pos, state);
    true
}

/// `JigsawBlockEntity.JointType`'s tag spelling for the ordinal the decoder
/// stored: `ROLLABLE` at 0, `ALIGNED` at 1 (`toString()`, which
/// `loadAdditional`'s `valueOf` reads back).
fn jigsaw_joint_tag(ordinal: u8) -> &'static str {
    if ordinal == 0 {
        JIGSAW_JOINT_ROLLABLE_TAG
    } else {
        JIGSAW_JOINT_ALIGNED_TAG
    }
}

/// The `JigsawBlockEntity` payload one edit writes, in the owning type's key
/// set. The priorities are `readVarInt` ints, so an out-of-range code truncates
/// through `as i32` exactly like vanilla's narrowing read.
fn jigsaw_block_payload(update: &JigsawBlockUpdate) -> Tag {
    JigsawBlock {
        name: update.name.clone(),
        target: update.target.clone(),
        pool: update.pool.clone(),
        final_state: update.final_state.clone(),
        joint: jigsaw_joint_tag(update.joint).to_string(),
        placement_priority: update.placement_priority as i32,
        selection_priority: update.selection_priority as i32,
    }
    .to_nbt()
}

/// `ServerGamePacketListenerImpl.handleSetStructureBlock`: writes the packet's
/// `StructureBlockEntity` fields, dispatches `SAVE_AREA`, `LOAD_AREA`, or
/// `SCAN_AREA`, broadcasts `S2C_BLOCK_ENTITY_DATA` (`0x07`) when the server
/// updates `offset`/`size`, and notifies chunk viewers with `0x09`.
fn apply_set_structure_block(
    dim: DimId,
    pos: BlockPos,
    update: StructureBlockUpdate,
) -> bool {
    if !block_cell_carries_block_entity(dim, pos, STRUCTURE_BLOCK_ENTITY_TYPE) {
        return false;
    }
    let key = (dim, pos.0, pos.1, pos.2);
    let action = update.action;
    let payload = structure_block_payload(key, &update);
    let mut block = StructureBlock::from_nbt(&payload);
    store_edited_block_entity(key, STRUCTURE_BLOCK_ENTITY_TYPE, payload);

    match action {
        STRUCTURE_BLOCK_UPDATE_DATA => {}
        STRUCTURE_BLOCK_UPDATE_SAVE_AREA => {
            if block.mode == "SAVE"
                && !block.name.is_empty()
                && block.size.0 > 0
                && block.size.1 > 0
                && block.size.2 > 0
            {
                if let Some(reg) = breg() {
                    if let Err(reason) = structure_block_save_area(dim, pos, &block, reg) {
                        eprintln!("[spine] structure block SAVE_AREA at {key:?} failed: {reason}");
                    }
                }
            }
        }
        STRUCTURE_BLOCK_UPDATE_LOAD_AREA => {
            if block.mode == "LOAD" && !block.name.is_empty() {
                if let Some(reg) = breg() {
                    match structure_block_load_area(dim, pos, &block, reg) {
                        Ok((tpl_size, _placed)) => {
                            block.size = (
                                tpl_size.0.clamp(0, STRUCTURE_BLOCK_MAX_SIZE),
                                tpl_size.1.clamp(0, STRUCTURE_BLOCK_MAX_SIZE),
                                tpl_size.2.clamp(0, STRUCTURE_BLOCK_MAX_SIZE),
                            );
                            store_edited_block_entity(
                                key,
                                STRUCTURE_BLOCK_ENTITY_TYPE,
                                block.to_nbt(),
                            );
                            broadcast_live_block_entity_data(dim, pos, STRUCTURE_BLOCK_ENTITY_TYPE);
                        }
                        Err(reason) => {
                            eprintln!(
                                "[spine] structure block LOAD_AREA at {key:?} failed: {reason}"
                            );
                        }
                    }
                }
            }
        }
        STRUCTURE_BLOCK_UPDATE_SCAN_AREA
            if block.mode == "SAVE" && !block.name.is_empty() =>
        {
            if let Some((detected_offset, detected_size)) =
                structure_block_scan_area(dim, pos, &block.name)
            {
                block.offset = detected_offset;
                block.size = detected_size;
                store_edited_block_entity(key, STRUCTURE_BLOCK_ENTITY_TYPE, block.to_nbt());
                broadcast_live_block_entity_data(dim, pos, STRUCTURE_BLOCK_ENTITY_TYPE);
            }
        }
        _ => {}
    }

    let state = block_at_dim(dim, pos.0, pos.1, pos.2);
    broadcast_block_update_dim(&client_snapshot(), dim, pos, state);
    true
}

/// `StructureMode`'s `toString()` spellings in ordinal order — what
/// `saveAdditional` writes under `mode` and `valueOf` reads back.
const STRUCTURE_BLOCK_MODES: [&str; 4] = ["SAVE", "LOAD", "CORNER", "DATA"];
/// `Mirror`'s spellings in ordinal order.
const STRUCTURE_BLOCK_MIRRORS: [&str; 3] = ["NONE", "LEFT_RIGHT", "FRONT_BACK"];
/// `Rotation`'s spellings in ordinal order.
const STRUCTURE_BLOCK_ROTATIONS: [&str; 4] = [
    "NONE",
    "CLOCKWISE_90",
    "CLOCKWISE_180",
    "COUNTERCLOCKWISE_90",
];
/// `StructureBlockEntity.UpdateType` ordinals (bounded to `0..=3` at decode).
const STRUCTURE_BLOCK_UPDATE_DATA: i64 = 0;
const STRUCTURE_BLOCK_UPDATE_SAVE_AREA: i64 = 1;
const STRUCTURE_BLOCK_UPDATE_LOAD_AREA: i64 = 2;
const STRUCTURE_BLOCK_UPDATE_SCAN_AREA: i64 = 3;
/// `StructureBlockEntity.SCAN_CORNER_BLOCKS_RANGE` (`80` blocks per axis in 1.21.1).
const STRUCTURE_BLOCK_SCAN_RANGE: i32 = 80;

/// Validate and normalize a structure template identifier into `(namespace, path)`,
/// rejecting path traversal (`..`), leading/trailing `/`, and non-ResourceLocation bytes.
fn structure_block_parse_id(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (ns, path) = match trimmed.split_once(':') {
        Some((n, p)) => (n, p),
        None => ("minecraft", trimmed),
    };
    if ns.is_empty()
        || path.is_empty()
        || !ns
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
        || !path
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"/_.-".contains(&b))
        || path.starts_with('/')
        || path.ends_with('/')
        || path.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    Some((ns.to_owned(), path.to_owned()))
}

/// Vanilla 1.21.1 saved structure path: `<world>/generated/<namespace>/structures/<path>.nbt`.
fn structure_template_disk_path(ns: &str, path: &str) -> std::path::PathBuf {
    world_save_dir()
        .join("generated")
        .join(ns)
        .join("structures")
        .join(format!("{path}.nbt"))
}

fn structure_block_mirror(raw: &str) -> crate::structure_transform::Mirror {
    match raw {
        "LEFT_RIGHT" => crate::structure_transform::Mirror::LeftRight,
        "FRONT_BACK" => crate::structure_transform::Mirror::FrontBack,
        _ => crate::structure_transform::Mirror::None,
    }
}

fn structure_block_rotation(raw: &str) -> crate::structure_transform::Rotation {
    match raw {
        "CLOCKWISE_90" => crate::structure_transform::Rotation::Clockwise90,
        "CLOCKWISE_180" => crate::structure_transform::Rotation::Clockwise180,
        "COUNTERCLOCKWISE_90" => crate::structure_transform::Rotation::Counterclockwise90,
        _ => crate::structure_transform::Rotation::None,
    }
}

/// Broadcast `ClientboundBlockEntityDataPacket` (`0x07`) for a live block entity
/// so open Structure Block / Jigsaw UIs refresh server-computed fields.
fn broadcast_live_block_entity_data(dim: DimId, pos: BlockPos, entity_type_name: &str) {
    let Some((_, tag)) = live_block_entity_snapshot((dim, pos.0, pos.1, pos.2)) else {
        return;
    };
    let Some(type_id) = crate::block_registry::block_entity_facts()
        .and_then(|facts| facts.type_id_of(entity_type_name))
    else {
        return;
    };
    let Ok(nbt_bytes) = crate::nbt::write_network_nbt(&tag) else {
        return;
    };
    let mut packet = Vec::with_capacity(16 + nbt_bytes.len());
    write_pos(&mut packet, pos.0, pos.1, pos.2);
    write_varint(&mut packet, i64::from(type_id));
    packet.extend_from_slice(&nbt_bytes);
    broadcast_chunk_dim_packet(
        dim,
        pos.0.div_euclid(16),
        pos.2.div_euclid(16),
        0x07,
        &packet,
    );
}

