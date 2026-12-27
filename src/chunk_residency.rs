// Chunk residency, eviction tickets, and parked chunk archives.

/// One sweep's eviction bounds: the most unticketed chunks it may unload and
/// how many ticks a chunk keeps its residency after it was last covered by a
/// player view window, the spawn ring, or a `/forceload` ticket.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LiveChunkUnloadPolicy {
    max_unticketed_chunks: usize,
    grace_ticks: u64,
}

/// What one unload or sweep did. `blocks_flushed` counts overlay cells
/// preserved — written to `flush_dir` or parked in `evicted_regions`;
/// `block_entities_unloaded` counts reclaimed container/sign/store records;
/// `entities_unloaded` counts the non-player mobs and item drops reclaimed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct LiveUnloadSummary {
    chunks_unloaded: usize,
    blocks_flushed: usize,
    block_entities_unloaded: usize,
    entities_unloaded: usize,
}

/// The last sweep tick a resident chunk sat inside a covered window: a
/// connected client's view, the spawn ring, or the forceload set. The sweep
/// stamps the covered chunks it sees; a resident chunk whose stamp is more
/// than `grace_ticks` old has lost its ticket and may be evicted.
fn live_chunk_tickets() -> &'static LockedMap<DimChunkKey, u64> {
    chunk_residency()
        .tickets
        .get_or_init(|| Mutex::new(HashMap::new()))
}

/// One mob drained out of the live stores for a parked chunk: the mob itself
/// plus every eid-keyed side record, so `rehydrate_evicted_chunk` puts a tamed
/// pet's owner, sitting flag, collar color and behavior back exactly as the
/// unload left them.
struct ParkedMob {
    mob: Arc<Mob>,
    live_state: Option<LiveMobState>,
    sitting_cat: bool,
    villager: Option<Villager>,
    sheared: bool,
    tags: Option<HashSet<String>>,
    attrs: Option<HashMap<String, f64>>,
    selector_attrs: Option<HashMap<String, f64>>,
}

/// Everything `park_evicted_chunk` drains out of the live stores for one
/// chunk, kept as the stores' own record types so a re-hydrate puts every
/// block, container, block entity and parked entity back exactly as the unload
/// left it.
#[derive(Default)]
struct EvictedChunkArchive {
    edits: HashMap<u32, u32>,
    chests: Vec<(DimBlockPos, HashMap<i16, Stack>)>,
    furnaces: Vec<(DimBlockPos, Furnace)>,
    brewing: Vec<(DimBlockPos, LiveBrewingStand)>,
    signs: Vec<(SignKey, SignLines)>,
    live_entities: Vec<(DimBlockPos, (i32, LiveBlockEntity))>,
    unified_entities: Vec<(DimBlockPos, BlockEntity)>,
    anvil_records: Vec<(DimBlockPos, AnvilNbt)>,
    crops: Vec<(DimBlockPos, u8)>,
    pending_loot: Vec<(DimBlockPos, PendingBlockLoot)>,
    mobs: Vec<ParkedMob>,
    drops: Vec<Drop>,
}

impl EvictedChunkArchive {
    /// Whether the drain carried anything at all — an archive with no records
    /// is not parked.
    fn has_records(&self) -> bool {
        !(self.edits.is_empty()
            && self.chests.is_empty()
            && self.furnaces.is_empty()
            && self.brewing.is_empty()
            && self.signs.is_empty()
            && self.live_entities.is_empty()
            && self.unified_entities.is_empty()
            && self.anvil_records.is_empty()
            && self.crops.is_empty()
            && self.pending_loot.is_empty()
            && self.mobs.is_empty()
            && self.drops.is_empty())
    }

    /// The block-entity-shaped records the drain carried: one entry per store
    /// record, so `block_entities_unloaded` counts the same cells a later
    /// flush would write.
    fn block_entity_records(&self) -> usize {
        self.chests.len()
            + self.furnaces.len()
            + self.brewing.len()
            + self.signs.len()
            + self.live_entities.len()
            + self.unified_entities.len()
            + self.anvil_records.len()
            + self.pending_loot.len()
    }
}

/// The parked state of one region: chunk coordinates to its archive.
type EvictedRegionArchive = std::collections::BTreeMap<(i32, i32), EvictedChunkArchive>;

/// Chunk-residency runtime state: the sweep stamps that keep resident chunks
/// ticketed, and the per-region archives an unload parks state in. One static
/// so the two halves of "what may evict / what was evicted" cannot drift into
/// separate lifecycles.
struct ChunkResidency {
    tickets: Registry<DimChunkKey, u64>,
    /// The compact per-region archive an unload parks its state in when no
    /// Anvil directory is asked for: region coordinates key the map so "what
    /// did region `(rx, rz)` lose" answers the way the `.mca` merge answers
    /// it on disk.
    evicted: Registry<(DimId, i32, i32), EvictedRegionArchive>,
}

static CHUNK_RESIDENCY: OnceLock<ChunkResidency> = OnceLock::new();
fn chunk_residency() -> &'static ChunkResidency {
    CHUNK_RESIDENCY.get_or_init(|| ChunkResidency {
        tickets: OnceLock::new(),
        evicted: OnceLock::new(),
    })
}

fn evicted_regions() -> &'static LockedMap<(DimId, i32, i32), EvictedRegionArchive> {
    chunk_residency()
        .evicted
        .get_or_init(|| Mutex::new(HashMap::new()))
}

/// The spawn ring in the Overworld — the `spawnChunkRadius` gamerule's window
/// around the world-spawn chunk, the set vanilla keeps entity-ticking at all
/// times. Only the Overworld carries a world spawn.
fn live_spawn_ticket_chunks() -> HashSet<DimChunkKey> {
    let (sx, _, sz, _) = *WORLD_SPAWN.lock().unwrap_or_else(|e| e.into_inner());
    let radius = command_gamerules()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get("spawnChunkRadius")
        .copied()
        .unwrap_or(2)
        .clamp(0, 32);
    let mut cells = HashSet::new();
    extend_chunk_square(
        &mut cells,
        (
            (sx.floor() as i32).div_euclid(16),
            (sz.floor() as i32).div_euclid(16),
        ),
        radius,
    );
    cells
        .into_iter()
        .map(|(cx, cz)| (DimId::Overworld, cx, cz))
        .collect()
}

/// The union of every connected client's held chunk window, tagged with the
/// dimension that client is in — the live answer to "which chunks is a player
/// looking at right now".
fn live_client_view_chunks() -> HashSet<DimChunkKey> {
    clients()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .flat_map(|client| {
            let dim = *client.dim.lock().unwrap_or_else(|e| e.into_inner());
            client
                .chunks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|&(cx, cz)| (dim, cx, cz))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The ticket check applied at the point of no return. A covered chunk — any
/// connected client's held window, the spawn ring, or the forceload set —
/// must never reach eviction, so `unload_unticketed_chunk_overlays` verifies
/// it itself rather than trusting every caller's covered set to be complete.
fn live_chunk_is_ticketed(dim: DimId, cx: i32, cz: i32) -> bool {
    live_spawn_ticket_chunks().contains(&(dim, cx, cz))
        || forceloaded()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(cx, cz))
        || live_client_view_chunks().contains(&(dim, cx, cz))
}

/// Does the chunk hold any block-entity-shaped record a flush must carry —
/// containers, furnaces, stands, signs, store entries, imported tags or a
/// pending loot roll? An empty answer with an empty overlay means the chunk
/// has nothing worth writing.
fn live_chunk_has_records(dim: DimId, cx: i32, cz: i32) -> bool {
    let in_chunk = |x: i32, z: i32| x >> 4 == cx && z >> 4 == cz;
    let block_in_chunk = |&(d, x, _, z): &DimBlockPos| d == dim && in_chunk(x, z);
    chests()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .any(|key| matches!(key, ContainerKey::Block(pos) if block_in_chunk(pos)))
        || furnaces()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(block_in_chunk)
        || live_brewing_stands()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(block_in_chunk)
        || signs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|&(d, x, _, z, _)| d == dim && in_chunk(x, z))
        || live_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .keys()
            .any(block_in_chunk)
        || unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .has_in_chunk(dim, cx, cz)
        || anvil_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(block_in_chunk)
        || pending_block_loot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(block_in_chunk)
}

/// Every chunk holding unloadable live state: overlay edits, any block-entity
/// store record, and the entities parked in it.
fn live_resident_chunks() -> HashSet<DimChunkKey> {
    let mut out: HashSet<DimChunkKey> = world().keys().into_iter().collect();
    let block_chunk = |&(d, x, _, z): &DimBlockPos| (d, x >> 4, z >> 4);
    out.extend(
        chests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .filter_map(|key| match key {
                ContainerKey::Block(pos) => Some(block_chunk(pos)),
                ContainerKey::Cart(_) => None,
            }),
    );
    // One store per statement: an array literal of `keys()` copies would keep
    // every block-entity store locked until the whole `for` finished.
    out.extend(
        furnaces()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(block_chunk),
    );
    out.extend(
        live_brewing_stands()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(block_chunk),
    );
    out.extend(
        anvil_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(block_chunk),
    );
    out.extend(
        live_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .keys()
            .map(block_chunk),
    );
    out.extend(
        unified_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .chunk_keys(),
    );
    out.extend(
        crops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(block_chunk),
    );
    out.extend(
        pending_block_loot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(block_chunk),
    );
    out.extend(
        signs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .map(|&(d, x, _, z, _)| (d, x >> 4, z >> 4)),
    );
    for mob in mobs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
    {
        let (x, _, z, _, _) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
        out.insert((
            mob.dim,
            (x.floor() as i32).div_euclid(16),
            (z.floor() as i32).div_euclid(16),
        ));
    }
    // Drops carry no dimension in this store; they are parked with the
    // Overworld chunk their position falls in, the same dim the legacy save
    // section writes them under.
    for item_drop in drops().lock().unwrap_or_else(|e| e.into_inner()).iter() {
        out.insert((
            DimId::Overworld,
            (item_drop.x.floor() as i32).div_euclid(16),
            (item_drop.z.floor() as i32).div_euclid(16),
        ));
    }
    out
}

/// Drain `(dim, cx, cz)` out of every live store into an archive. The caller
/// decides whether the archive is parked in `evicted_regions` or dropped after
/// a disk flush — either way the live copies are gone, which is what
/// "unloaded" means. Derived per-chunk caches (`op_bands`, `section_store`,
/// `chunk_versions`) are dropped too: they rebuild on demand and their memory
/// is the exploration memory this unloader exists to reclaim.
fn park_evicted_chunk(dim: DimId, cx: i32, cz: i32) -> EvictedChunkArchive {
    let in_chunk = |x: i32, z: i32| x >> 4 == cx && z >> 4 == cz;
    let mut archive = EvictedChunkArchive {
        edits: world()
            .remove(&(dim, cx, cz))
            .unwrap_or_default(),
        ..EvictedChunkArchive::default()
    };
    {
        let mut store = chests().lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<ContainerKey> = store
            .keys()
            .copied()
            .filter(|key| {
                matches!(key, ContainerKey::Block((d, x, _, z)) if *d == dim && in_chunk(*x, *z))
            })
            .collect();
        for key in keys {
            if let (ContainerKey::Block(pos), Some(slots)) = (key, store.remove(&key)) {
                archive.chests.push((pos, slots));
            }
        }
    }
    {
        let mut store = furnaces().lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<DimBlockPos> = store
            .keys()
            .copied()
            .filter(|&(d, x, _, z)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(furnace) = store.remove(&key) {
                remove_furnace_at(key.0, key.1, key.2, key.3);
                archive.furnaces.push((key, furnace));
            }
        }
    }
    {
        let mut store = live_brewing_stands()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let keys: Vec<DimBlockPos> = store
            .keys()
            .copied()
            .filter(|&(d, x, _, z)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(stand) = store.remove(&key) {
                archive.brewing.push((key, stand));
            }
        }
    }
    {
        let mut store = signs().lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<SignKey> = store
            .keys()
            .copied()
            .filter(|&(d, x, _, z, _)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(lines) = store.remove(&key) {
                archive.signs.push((key, lines));
            }
        }
    }
    {
        let mut store = live_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let keys: Vec<DimBlockPos> = store
            .entries
            .keys()
            .copied()
            .filter(|&(d, x, _, z)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(entry) = store.remove_entry(key) {
                archive.live_entities.push((key, entry));
            }
        }
        store.chunk_versions.remove(&(dim, cx, cz));
    }
    archive.unified_entities = unified_block_entities()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove_chunk(dim, cx, cz);
    {
        let mut store = anvil_block_entities()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let keys: Vec<DimBlockPos> = store
            .keys()
            .copied()
            .filter(|&(d, x, _, z)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(tag) = store.remove(&key) {
                archive.anvil_records.push((key, tag));
            }
        }
    }
    {
        let mut store = crops().lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<DimBlockPos> = store
            .keys()
            .copied()
            .filter(|&(d, x, _, z)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(age) = store.remove(&key) {
                archive.crops.push((key, age));
            }
        }
    }
    {
        let mut store = pending_block_loot()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let keys: Vec<DimBlockPos> = store
            .keys()
            .copied()
            .filter(|&(d, x, _, z)| d == dim && in_chunk(x, z))
            .collect();
        for key in keys {
            if let Some(loot) = store.remove(&key) {
                archive.pending_loot.push((key, loot));
            }
        }
    }
    chunk_versions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(dim, cx, cz));
    op_bands().map.remove(&(dim, cx, cz));
    section_store().map.remove(&(dim, cx, cz));
    archive
}

/// Drain the non-player entities a chunk held: mobs keyed by dimension, plus
/// item drops, which this store keeps dimension-agnostic and which are
/// therefore reclaimed only with the Overworld chunk their position falls in.
/// Connected players are never in either store — `clients()` is a separate
/// list the unloader never touches. The drained records come back to the
/// caller so a park keeps them instead of losing them outright; each mob's
/// eid-keyed side records (behavior state, sitting flag, villager data,
/// shearing, tags, attributes) travel with it.
fn drain_chunk_entities(dim: DimId, cx: i32, cz: i32) -> (usize, Vec<ParkedMob>, Vec<Drop>) {
    let mut parked_mobs = Vec::new();
    {
        let mut ms = mobs().lock().unwrap_or_else(|e| e.into_inner());
        let mut i = 0;
        while i < ms.len() {
            let in_chunk = ms[i].dim == dim && {
                let (x, _, z, _, _) = *ms[i].pos.lock().unwrap_or_else(|e| e.into_inner());
                (x.floor() as i32).div_euclid(16) == cx
                    && (z.floor() as i32).div_euclid(16) == cz
            };
            if in_chunk {
                parked_mobs.push(ms.remove(i));
            } else {
                i += 1;
            }
        }
    }
    if !parked_mobs.is_empty() {
        bump_mob_death_epoch();
    }
    // One store lock per statement: a `MutexGuard` temporary inside a struct
    // literal lives to the end of the whole expression, which would hold every
    // store at once — and re-locking `attrs()` there deadlocks. The loop is a
    // plain `for` rather than a `map` closure so each side-table guard is
    // released at its own statement instead of at the end of the call.
    let mut parked: Vec<ParkedMob> = Vec::with_capacity(parked_mobs.len());
    for mob in parked_mobs {
        let eid = mob.eid;
        let live_state = live_mob_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        let sitting_cat = sitting_cats()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        let villager = live_villagers()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        let sheared = sheared()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
        let tags = tags()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&format!("e:{eid}"));
        let (attrs_map, selector_attrs) = {
            let mut attrs = attrs().lock().unwrap_or_else(|e| e.into_inner());
            (
                attrs.remove(&format!("e:{eid}")),
                attrs.remove(&format!("e:m:{eid}")),
            )
        };
        parked.push(ParkedMob {
            mob,
            live_state,
            sitting_cat,
            villager,
            sheared,
            tags,
            attrs: attrs_map,
            selector_attrs,
        });
    }
    let mut parked_drops = Vec::new();
    let drop_dim_index = drop_dims()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    {
        let mut ds = drops().lock().unwrap_or_else(|e| e.into_inner());
        let mut i = 0;
        while i < ds.len() {
            let in_dim = drop_dim_in(&drop_dim_index, ds[i].eid) == dim;
            let in_chunk = in_dim
                && (ds[i].x.floor() as i32).div_euclid(16) == cx
                && (ds[i].z.floor() as i32).div_euclid(16) == cz;
            if in_chunk {
                parked_drops.push(ds.remove(i));
            } else {
                i += 1;
            }
        }
    }
    if dim != DimId::Overworld && !parked_drops.is_empty() {
        let mut dims = drop_dims().lock().unwrap_or_else(|e| e.into_inner());
        for d in &parked_drops {
            dims.remove(&d.eid);
        }
    }
    (parked.len() + parked_drops.len(), parked, parked_drops)
}

/// Evict one unticketed chunk: flush its dirty overlay and block entities to
/// `flush_dir` (or park them in `evicted_regions` when no directory is given),
/// then reclaim the live overlay cells, container stores, block entities and
/// non-player entities the chunk held. The flush runs before anything is
/// removed, so a failed write aborts the unload, the chunk stays resident and
/// no edit is ever lost. A chunk still covered by a player window, the spawn
/// ring or `/forceload` is refused outright.
fn unload_unticketed_chunk_overlays(
    dim: DimId,
    cx: i32,
    cz: i32,
    flush_dir: Option<&std::path::Path>,
) -> Result<LiveUnloadSummary, String> {
    if live_chunk_is_ticketed(dim, cx, cz) {
        return Err(format!("chunk ({dim:?}, {cx}, {cz}) is still ticketed"));
    }
    with_save_guard(|| {
        let mut summary = LiveUnloadSummary::default();
        if let Some(dir) = flush_dir {
            // The flush reads the live stores, so it runs before the drain;
            // a failed write leaves the chunk resident and loses nothing.
            let dirty = world()
                .read(&(dim, cx, cz))
                .get(&(dim, cx, cz))
                .is_some_and(|edits| !edits.is_empty())
                || live_chunk_has_records(dim, cx, cz);
            if dirty {
                summary.blocks_flushed = flush_single_chunk_to_anvil_dir(dir, dim, cx, cz)?;
            }
            let dropped = park_evicted_chunk(dim, cx, cz);
            summary.block_entities_unloaded = dropped.block_entity_records();
            // The flush preserved the edits; the dropped archive is only the
            // drain record, so count the cells the flush wrote.
            debug_assert_eq!(summary.blocks_flushed, dropped.edits.len());
            // A disk flush carries only blocks and block entities, so the
            // drained entities are reclaimed outright.
            summary.entities_unloaded = drain_chunk_entities(dim, cx, cz).0;
        } else {
            let mut archive = park_evicted_chunk(dim, cx, cz);
            let (entities, mobs, item_drops) = drain_chunk_entities(dim, cx, cz);
            archive.mobs = mobs;
            archive.drops = item_drops;
            summary.entities_unloaded = entities;
            summary.block_entities_unloaded = archive.block_entity_records();
            summary.blocks_flushed = archive.edits.len();
            if archive.has_records() {
                evicted_regions()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry((dim, cx.div_euclid(32), cz.div_euclid(32)))
                    .or_default()
                    .insert((cx, cz), archive);
            }
        }
        live_chunk_tickets()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(dim, cx, cz));
        if summary.blocks_flushed > 0
            || summary.block_entities_unloaded > 0
            || summary.entities_unloaded > 0
        {
            summary.chunks_unloaded = 1;
        }
        Ok(summary)
    })
}

/// Evict resident chunks that have lost their ticket. A chunk covered by an
/// active player view window (the caller's set plus every live client's held
/// window), the Overworld spawn ring or `/forceload` is stamped and never
/// unloaded; the rest age by `grace_ticks` from their last stamp and are
/// unloaded up to `max_unticketed_chunks` per call. Each unload preserves its
/// blocks to `flush_dir` (or `evicted_regions`) before reclaiming, so a failed
/// write aborts that chunk's eviction rather than losing an edit.
fn sweep_unticketed_regions(
    active_player_chunks: &HashSet<DimChunkKey>,
    forceloaded_chunks: &HashSet<(i32, i32)>,
    policy: LiveChunkUnloadPolicy,
    current_tick: u64,
    flush_dir: Option<&std::path::Path>,
) -> Result<LiveUnloadSummary, String> {
    let mut covered = live_client_view_chunks();
    covered.extend(active_player_chunks.iter().copied());
    // The forceload set is dimension-agnostic server state — a ticket at
    // `(cx, cz)` covers that chunk in every registered dimension.
    {
        let forced = forceloaded().lock().unwrap_or_else(|e| e.into_inner());
        for dim in DimId::all_registered() {
            for &(cx, cz) in forceloaded_chunks.iter().chain(forced.iter()) {
                covered.insert((dim, cx, cz));
            }
        }
    }
    covered.extend(live_spawn_ticket_chunks());
    let mut residents = live_resident_chunks();
    {
        let mut tickets = live_chunk_tickets()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for key in covered.intersection(&residents) {
            tickets.insert(*key, current_tick);
        }
    }
    residents.retain(|key| !covered.contains(key));
    let mut candidates: Vec<DimChunkKey> = residents.into_iter().collect();
    candidates.sort();
    let mut summary = LiveUnloadSummary::default();
    for (dim, cx, cz) in candidates {
        if summary.chunks_unloaded >= policy.max_unticketed_chunks {
            break;
        }
        let last = live_chunk_tickets()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(dim, cx, cz))
            .copied()
            .unwrap_or(0);
        if current_tick.saturating_sub(last) < policy.grace_ticks {
            continue;
        }
        let step = unload_unticketed_chunk_overlays(dim, cx, cz, flush_dir)?;
        summary.chunks_unloaded += step.chunks_unloaded;
        summary.blocks_flushed += step.blocks_flushed;
        summary.block_entities_unloaded += step.block_entities_unloaded;
        summary.entities_unloaded += step.entities_unloaded;
    }
    Ok(summary)
}

/// Re-hydrate a chunk parked in `evicted_regions`: the parked overlay and
/// every drained store record returns to the live world exactly as the unload
/// left it, with the derived caches left to rebuild on demand.
fn rehydrate_evicted_chunk(dim: DimId, cx: i32, cz: i32) -> bool {
    let archive = {
        let mut regions = evicted_regions()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let region_key = (dim, cx.div_euclid(32), cz.div_euclid(32));
        let archive = regions
            .get_mut(&region_key)
            .and_then(|region| region.remove(&(cx, cz)));
        if regions
            .get(&region_key)
            .is_some_and(|region| region.is_empty())
        {
            regions.remove(&region_key);
        }
        archive
    };
    let Some(archive) = archive else {
        return false;
    };
    with_save_guard(|| {
        if !archive.edits.is_empty() {
            world().insert((dim, cx, cz), archive.edits);
        }
        for (pos, slots) in archive.chests {
            chests()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(ContainerKey::Block(pos), slots);
        }
        for (pos, furnace) in archive.furnaces {
            furnaces()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pos, furnace);
            wake_furnace_at(pos.0, pos.1, pos.2, pos.3);
        }
        for (pos, stand) in archive.brewing {
            live_brewing_stands()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pos, stand);
        }
        for (key, lines) in archive.signs {
            signs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, lines);
        }
        {
            let mut store = live_block_entities()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for (pos, entry) in archive.live_entities {
                store.insert_entry(pos, entry);
            }
        }
        if !archive.unified_entities.is_empty() {
            let mut store = unified_block_entities()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for (pos, entity) in archive.unified_entities {
                store.insert(pos, entity);
            }
        }
        for (pos, tag) in archive.anvil_records {
            anvil_block_entities()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pos, tag);
        }
        for (pos, age) in archive.crops {
            crops()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pos, age);
        }
        for (pos, loot) in archive.pending_loot {
            pending_block_loot()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pos, loot);
        }
        for parked in archive.mobs {
            let eid = parked.mob.eid;
            if let Some(state) = parked.live_state {
                live_mob_states()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(eid, state);
            }
            if parked.sitting_cat {
                sitting_cats()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(eid);
            }
            if let Some(villager) = parked.villager {
                live_villagers()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(eid, villager);
            }
            if parked.sheared {
                sheared()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(eid);
            }
            if let Some(tag_set) = parked.tags {
                tags()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(format!("e:{eid}"), tag_set);
            }
            {
                let mut attrs = attrs().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(values) = parked.attrs {
                    attrs.insert(format!("e:{eid}"), values);
                }
                if let Some(values) = parked.selector_attrs {
                    attrs.insert(format!("e:m:{eid}"), values);
                }
            }
            mobs()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(parked.mob);
        }
        for d in &archive.drops {
            note_drop_dim(d.eid, dim);
        }
        drops()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(archive.drops);
    });
    true
}
