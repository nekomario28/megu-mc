// SPDX-License-Identifier: LGPL-3.0-or-later

/// The locked half of `sendNextChunks`: window reconcile, pending feed,
/// vanilla quota selection, and the batch write. `resolve` inside
/// `select_batch` is the port's `ChunkMap.getChunk` — a cache `Hit` is a
/// `LevelChunk` that can go out now, a `Miss` stays pending exactly like a
/// chunk that has not reached FULL.
#[allow(clippy::too_many_arguments)]
fn chunk_send_pass_locked(
    client: &Client,
    sock: &mut ChunkSock<'_>,
    seen: &mut EntityIntSet,
    ack: &mut ChunkFeedback,
    sent: &mut HashSet<(i32, i32)>,
    gen: &mut GenSources,
    dim: DimId,
    window: ChunkWindow,
    occluded: bool,
    allow_generate: bool,
    announce_center: bool,
    // Entity pairing reads both while the sender locks are held; they are
    // sampled before the locks so the pass never nests `pos`/`view` inside
    // `seen → ack → chunks → gen`.
    player: (f64, f64),
    view: i32,
    ready_frames: &megu_core::coords::CoordMap<(i32, i32), Arc<[u8]>>,
    // The window's unsent chunks as `warm_chunk_frames` resolved them this
    // tick. Only `sent` can change between that read and this pass, and it only
    // grows (the unloads below drop chunks the window does not contain), so
    // membership is re-checked against `sent` rather than rescanning the box.
    window_unsent: &megu_core::coords::CoordSet<(i32, i32)>,
) -> bool {
    let tick = TICK_IDX.load(Ordering::Relaxed);
    let compression = sock.with(|s| socket_compression(s));
    // Latch vanilla's `PlayerConnection.isMemoryConnection()` input from the
    // peer address once per connection (a respawn rebuilds `ack`, so it
    // re-latches next pass): a loopback peer is this process's own player, which
    // banks quota at its own ramp instead of the seeded nine chunks a tick.
    if !ack.local_known() {
        let local = sock.with(|s| s.peer_addr().is_ok_and(|a| a.ip().is_loopback()));
        ack.set_local(local);
    }
    let previous = sock
        .with(|s| with_play_wire(s, |play| play.chunk_delivery.note_window(window)))
        .flatten();
    // Chunks leaving the window get an explicit unload — vanilla keeps client
    // memory bounded and the set now means exactly "chunks the client holds".
    for c in window.leaving(previous, sent) {
        let mut p = Vec::with_capacity(8);
        p.extend_from_slice(&c.1.to_be_bytes()); // wire order: chunkZ, chunkX
        p.extend_from_slice(&c.0.to_be_bytes());
        if sock.with(|s| send_packet(s, 0x21, p)).is_err() {
            return true;
        }
        sent.remove(&c);
    }
    // `gen` keeps the window plus a one-chunk halo: a held chunk's light still
    // reads neighbour emitters after that neighbour leaves the send window.
    let keep = i64::from(window.radius) + 2;
    let (wx, wz) = (i64::from(window.center.0), i64::from(window.center.1));
    gen.retain(|&(x, z), _| (i64::from(x) - wx).abs() <= keep && (i64::from(z) - wz).abs() <= keep);
    // Defense-in-depth bound: `sent` may never hold more than one window bounding
    // box; the prune above enforces it, this retain is the invariant.
    if sent.len() > sent_chunks_bound(window.radius) {
        sent.retain(|&c| window.contains(c));
    }
    // The centre update is not part of a batch, but it is the answer a view
    // request waits for even when nothing new is sent.
    if (announce_center || previous.is_some_and(|old| old.center != window.center))
        && !announce_chunk_cache_center(sock, window.center)
    {
        return true;
    }
    // Feed `pendingChunks`: vanilla's `ChunkMap.updateChunkTracking` marks a
    // chunk pending the moment it reaches `FULL` — the column exists for this
    // client — and `sendNextChunks` resolves each entry through
    // `ChunkMap.getChunk`, keeping the ones that are not there yet. Admission
    // therefore asks about the *column*, never the connection-local `gen`: gating
    // it on `chunk_light_settled` silently withheld a generated chunk the frame
    // builder can light on demand, so a join streamed the login burst and then
    // starved. A column worldgen has not reached yet is admitted under
    // `allow_generate`; without it only generated columns are tracked.
    for &c in window_unsent {
        if ack.pending_contains(c) {
            continue;
        }
        if !allow_generate && !spectator_chunk_allowed(dim, c.0, c.1) {
            continue;
        }
        ack.mark_pending(c);
    }
    ack.retain_pending(|c| window.contains(c) && !sent.contains(&c));
    ack.retain_gated_sent(|c| window.contains(c));
    // Observable stall accounting: a column the sender picked and still cannot
    // resolve past `CHUNK_STALL_TICKS` is reported once and escalated inline.
    let stalled = chunk_stall_sweep(client.eid, window_unsent, tick);
    let mut forced_builds = 0usize;
    // Columns an escalated inline build produced: their light may predate a
    // neighbour's emitters, so they stay out of the gated-sent relight skip.
    let mut forced_chunks: HashSet<(i32, i32)> = HashSet::new();
    // Picks this pass could not resolve; the next pass ages their stall episode.
    let mut unresolved: Vec<(i32, i32)> = Vec::new();
    let batch = ack.select_batch(window.center, tick, |c| {
        match chunk_frame_lookup(compression, gen, dim, c.0, c.1, occluded) {
            ChunkFrameLookup::Hit(frame) => Some(frame),
            // If live fluid/block ticks bumped `chunk_versions_3x3` between
            // worker completion and send lookup, deliver the already-built
            // background frame without blocking the connection thread.
            ChunkFrameLookup::Miss(plan) => match ready_frames.get(&c) {
                Some(frame) => Some(Arc::clone(frame)),
                // Bounded wait exhausted: settle the 3x3 emitters the frame's
                // light reads from the shared cache and build inline. This is
                // the last resort that keeps `pendingChunks` draining when a
                // neighbour's emitters never land in `gen`, and it is counted
                // and logged rather than silent.
                None if stalled.contains(&c) && forced_builds < CHUNK_STALL_FORCED_PER_PASS => {
                    forced_builds += 1;
                    forced_chunks.insert(c);
                    CHUNK_STALL_FORCED.fetch_add(1, Ordering::Relaxed);
                    chunk_packet_cache()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .seed_emitters(current_gen_seq(), dim, occluded, &[c], gen);
                    Some(build_chunk_frame_inline(*plan, gen, compression))
                }
                None => {
                    unresolved.push(c);
                    None
                }
            },
        }
    });
    chunk_stall_note_unresolved(client.eid, &unresolved, tick);
    if !batch.is_empty() {
        if sock.with(|s| send_packet(s, 0x0d, vec![])).is_err() {
            return true;
        }
        let player_chunk = (spatial_chunk_coord(player.0), spatial_chunk_coord(player.1));
        // One snapshot read per batch — the interest sweep republishes it
        // every tick, and pairing must not re-lock per chunk.
        let interest = INTEREST_SNAPSHOT
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        // Chunks delivered with settled light encode it, so their neighbours
        // already had the emitters recorded and the resend would repeat
        // identical bytes; `note_chunk_delivered` still collects dirty
        // neighbours for the ungated sends (pre-play initial stream, lane
        // resends) and for frames the bounded-wait fallback built early.
        let mut dirty: std::collections::HashSet<(i32, i32)> = std::collections::HashSet::new();
        let mut delivered = 0usize;
        for ((cx, cz), frame) in &batch {
            if sock
                .with(|s| write_shared_frame_arc(s, frame.clone()))
                .is_err()
            {
                return true;
            }
            delivered += 1;
            note_chunk_delivered(sock, sent, gen, &mut dirty, dim, *cx, *cz);
            if !forced_chunks.contains(&(*cx, *cz)) {
                ack.mark_gated_sent((*cx, *cz));
            }
            // Vanilla `ServerEntity.sendPairingData`: entities whose chunk
            // just went out spawn in the same batch, spawn + data +
            // equipment bundled, instead of waiting for the interest sweep.
            pair_chunk_entities(
                client,
                seen,
                sock,
                dim,
                *cx,
                *cz,
                player,
                player_chunk,
                view,
                interest.as_deref(),
            );
        }
        // A neighbour lit before this batch could not see the emitters
        // generated now, so its light is recomputed and re-sent — but only
        // for chunks that were NOT themselves sent under the settled gate:
        // a gated chunk's neighbours already had its emitters recorded when
        // they went out, so resending them would repeat identical bytes.
        for (cx, cz) in dirty {
            if !sent.contains(&(cx, cz)) || ack.gated_sent_contains((cx, cz)) {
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
                return true;
            }
        }
        if sock.with(|s| send_packet(s, 0x0c, encode_chunk_batch_finished(delivered))).is_ok() {
            ack.sent_batch(Instant::now(), delivered);
        }
    }
    ack.has_pending() || window_unsent.iter().any(|c| !sent.contains(c))
}

/// Whether the light a column's frame would encode is already final — the
/// port's `FULL`. Vanilla reaches that state when the chunk and its
/// neighbourhood are generated and lit; here the proofs are:
///
/// - the live-light engine holds a settled, version-current result for it, or
/// - every chunk in its 3x3 emitter neighbourhood already has recorded
///   emitters in `gen` — or can never produce any for this client (an
///   ungenerated neighbour under `spectatorsGenerateChunks=off` legitimately
///   contributes nothing).
///
/// `gen` is checked before `settled_live_light` because the common case is
/// the cheap hashmap scan; the settled lookup is the fallback for chunks the
/// live engine already owns.
///
/// This answers a *scheduling* question, owned by `warm_chunk_frames`: whether
/// to spend delivery-pool and generation budget on the column now. It is not
/// the delivery admission test — that one is the column's own availability (see
/// `chunk_send_pass_locked`). The frame builder settles light on demand through
/// `stored_gen_sky_light` / `stored_gen_block_light`, so a neighbour whose
/// emitters are not cached yet must never withhold a generated chunk.
fn chunk_light_settled(
    dim: DimId,
    cx: i32,
    cz: i32,
    gen: &GenSources,
    allow_generate: bool,
) -> bool {
    let mut gen_complete = true;
    for dx in -1..=1 {
        for dz in -1..=1 {
            let (nx, nz) = (cx + dx, cz + dz);
            if gen.contains_key(&(nx, nz)) {
                continue;
            }
            if allow_generate || spectator_chunk_allowed(dim, nx, nz) {
                gen_complete = false;
                break;
            }
        }
        if !gen_complete {
            break;
        }
    }
    gen_complete || settled_live_light(dim, cx, cz).is_some()
}

/// The entity interest snapshot `interest_tick` publishes for chunk
/// pairing: vanilla's `ServerEntity.sendPairingData` fires when the chunk is
/// sent, which is earlier than the next interest sweep. Global, not
/// thread-local: the tick thread publishes it and both the tick sender and
/// connection-thread pumps read it.
static INTEREST_SNAPSHOT: OnceLock<Mutex<Option<Arc<InterestSnapshot>>>> = OnceLock::new();

struct InterestSnapshot {
    ents: Vec<TrackedSpawn>,
    index: InterestChunkIndex,
}

#[allow(clippy::too_many_arguments)]
fn pair_chunk_entities(
    client: &Client,
    seen: &mut EntityIntSet,
    sock: &mut ChunkSock<'_>,
    dim: DimId,
    cx: i32,
    cz: i32,
    player: (f64, f64),
    player_chunk: (i32, i32),
    view: i32,
    snapshot: Option<&InterestSnapshot>,
) {
    let Some(snapshot) = snapshot else {
        return;
    };
    let Some(&(start, end)) = snapshot.index.ranges.get(&(dim, cx, cz)) else {
        return;
    };
    for &entity_index in &snapshot.index.order[start..end] {
        let entity = &snapshot.ents[entity_index];
        let eid = entity.eid;
        if seen.contains(&eid)
            || !interest_entity_eligible(client, entity, dim, player, player_chunk, view)
        {
            continue;
        }
        // The same bundle `sync_entity_interest_indexed_inner` emits:
        // spawn + data + equipment inside one bundle delimiter pair.
        let packets = entity.spawn.packets();
        let bundled = packets.len() > 1;
        let mut delivered = true;
        sock.with(|s| {
            if bundled && send_packet(s, 0x00, encode_play_bundle_delimiter().1).is_err() {
                delivered = false;
                return;
            }
            for (id, body) in packets {
                if id == 0x01 {
                    with_play_wire(s, |play| play.remember_spawn(&body));
                }
                if send_packet(s, id, body).is_err() {
                    delivered = false;
                    return;
                }
            }
            if bundled && send_packet(s, 0x00, encode_play_bundle_delimiter().1).is_err() {
                delivered = false;
            }
        });
        if delivered {
            seen.insert(eid);
        }
    }
}

/// Skip one **unnamed-root** network NBT value (the shape carried inside a
/// `minecraft:dimension_type` registry entry) starting at `*p`. Returns false on any
/// truncation or absurd length, so a corrupt `config_packets.bin` fails closed rather than
/// handing out a wrong dimension id.
fn nbt_wire_skip(data: &[u8], p: &mut usize, depth: usize) -> bool {
    if depth > 32 || *p >= data.len() {
        return false;
    }
    let tag = data[*p];
    *p += 1;
    nbt_wire_value(data, p, tag, depth)
}
/// Skip the *payload* of a value whose tag byte has already been consumed.
/// Delegates to `megu_core::nbt_wire` — the canonical iterative, allocation-
/// free skipper — so hostile shapes fail closed under `NbtWireLimits` instead
/// of looping: `TAG_List(TAG_End, 1 << 20)` is a list of zero-byte elements
/// that used to burn ~1M iterations per frame, and `elem == 0 && n != 0` is
/// rejected outright as `InvalidEmptyElementList`.
fn nbt_wire_value(data: &[u8], p: &mut usize, tag: u8, _depth: usize) -> bool {
    if *p > data.len() {
        return false;
    }
    let Ok(consumed) = megu_core::nbt_wire::skip_nbt_payload(
        tag,
        &data[*p..],
        megu_core::nbt_wire::NbtWireLimits::default(),
    ) else {
        return false;
    };
    *p += consumed;
    true
}

/// The `dimension_type` registry ids from the exchange stream actually sent,
/// indexed by `DimId::index()`.
///
/// The registry order is a property of that stream, not of this port's slot order:
/// `Overworld = 0`, `End = 2`, `Nether = 3` (slot 1 is `overworld_caves`, which the server
/// never sends a player to). Reading the blob keeps the wire id and the 0x2b/0x47 payload in
/// agreement if the blob is ever regenerated with a different order.
fn parse_dim_type_wire_ids() -> Option<[i32; 3]> {
    for (id, packet) in load_config_packets() {
        if id != 0x07 {
            continue;
        }
        let (name, body) = config_registry_header(&packet)?;
        if name != "minecraft:dimension_type" {
            continue;
        }
        return dim_wire_ids_from_entries(registry_wire_entries(body)?);
    }
    None
}

/// Map `dimension_type` registry entry names to their wire ids, indexed by
/// `DimId::index()`. A datapack dimension can register a slot >= 3 whose
/// canonical id also appears as a registry entry name; the pinned table only
/// has room for the three vanilla ids, so out-of-range slots are skipped
/// rather than indexing past the array.
fn dim_wire_ids_from_entries(entries: Vec<(&str, &[u8])>) -> Option<[i32; 3]> {
    let mut ids = [-1i32; 3];
    for (index, (entry, _)) in entries.into_iter().enumerate() {
        if let Some(dim) = DimId::parse_dimension_id(entry) {
            if dim.index() < ids.len() {
                ids[dim.index()] = index as i32;
            }
        }
    }
    ids.iter().all(|&id| id >= 0).then_some(ids)
}

static DIM_WIRE_IDS: OnceLock<Option<[i32; 3]>> = OnceLock::new();
/// Fallback for a server started without a readable `config_packets.bin`: the ids in the
/// pinned blob this crate ships. The unit test asserts these are the values actually parsed.
const DIM_WIRE_IDS_FALLBACK: [i32; 3] = [0, 3, 2];
fn dim_type_wire_ids() -> [i32; 3] {
    *DIM_WIRE_IDS
        .get_or_init(parse_dim_type_wire_ids)
        .as_ref()
        .unwrap_or(&DIM_WIRE_IDS_FALLBACK)
}
fn dim_type_wire_id(dim: DimId) -> i32 {
    if dim.is_vanilla() {
        return dim_type_wire_ids()[dim.index()];
    }
    // A custom dimension answers the index its `dimension_type` holds in the merged
    // registry — where its datapack's type file landed or where
    // `append_custom_dimension_types` appended it — never a slot number.
    let Some(spec) = worldgen::dimension_spec(dim) else {
        return dim_type_wire_ids()[0];
    };
    let found = dim_type_entry_ids()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(spec.type_key)
        .copied();
    found.unwrap_or_else(|| dim_type_wire_ids()[0])
}

/// 0x2b Join Game. Every dimension type the client can be moved into is declared so a
/// later 0x47 Respawn can name one the client already knows; the spawn info carries the
/// dimension the player actually starts in.
fn hardcore_enabled() -> bool {
    std::env::var("MEGU_HARDCORE")
        .ok()
        .as_deref()
        .and_then(ops_bool_str)
        .unwrap_or(false)
}

fn join_game(dim: DimId, gm: u8, eid: i32) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&eid.to_be_bytes());
    p.push(u8::from(hardcore_enabled()));
    let dimensions = DimId::all_registered();
    write_varint(&mut p, dimensions.len() as i64);
    for d in dimensions {
        write_str(&mut p, d.dimension_id());
    }
    write_varint(&mut p, live_max_players() as i64);
    write_varint(&mut p, i64::from(live_view_distance()));
    write_varint(&mut p, i64::from(live_simulation_distance()));
    p.push(0);
    p.push(1);
    p.push(0);
    p.extend_from_slice(&spawn_info_dim(dim, gm));
    p.push(0); // secure chat off
    p
}

/// The spawn-info sub-struct shared by 0x2b Join Game and 0x47 Respawn. `dim_type` is the
/// registry id from `config_packets.bin` (NOT `DimId::index()`), and the name is the
/// dimension's resource id.
fn spawn_info_dim(dim: DimId, gm: u8) -> Vec<u8> {
    let mut p = Vec::new();
    write_varint(&mut p, dim_type_wire_id(dim) as i64);
    write_str(&mut p, dim.dimension_id());
    // `hashedSeed` is `BiomeManager.obfuscateSeed(levelSeed)`: the client's
    // biome zoom reads it, so a zero here shifts every biome-blend boundary.
    p.extend_from_slice(
        &crate::generation_math::biome_zoom_seed(WORLD_SEED.load(Ordering::Relaxed)).to_be_bytes(),
    );
    p.push(gm);
    p.push(255); // prev -1

    // `isDebug`/`isFlat` are level-data flags — `PrimaryLevelData`'s worldgen
    // type — so every dimension's spawn info answers the world's overworld
    // preset, not the dimension's own generator.
    let (is_debug, is_flat) = worldgen::world_spawn_flags();
    p.push(u8::from(is_debug));
    p.push(u8::from(is_flat));
    p.push(0); // no death loc
    write_varint(&mut p, 0);
    p
}

