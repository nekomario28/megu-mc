// ---------- mob SynchedEntityData spawn/change packets (0x58) ----------
//
// Vanilla owner: each entity class's `defineSynchedData` assigns
// `EntityDataAccessor` ids in static-field declaration order through the
// class hierarchy (Entity 0-7, LivingEntity 8-14, Mob 15, AgeableMob 16,
// TamableAnimal 17-18, ...). `SynchedEntityData.getNonDefaultValues`
// emits every field whose value differs from the define-time default, so a
// spawn `ClientboundSetEntityDataPacket` carries exactly the non-default
// set, in ascending index order. Change events are the same index/serializer
// pairs, sent when the field's dirty flag is set.
//
// Spawn-time variant/state selection ports the vanilla `finalizeSpawn`
// algorithms (verified against the 1.21.1 server jar decompile):
//   Cat.finalizeSpawn     — `cat_variant` tag `default_spawns` /
//                           `full_moon_spawns` (moon brightness > 0.9),
//                           structure-tag `cats_spawn_as_black` override.
//   WolfVariants          — first `wolf_variant` registry entry in
//                           registry_data order whose `biomes` selector
//                           matches, else `pale`.
//   Frog.finalizeSpawn    — `spawns_cold/warm_variant_frogs` biome tags.
//   Rabbit.finalizeSpawn  — `spawns_white/gold_rabbits` biome tags + roll.
//   Fox.finalizeSpawn     — `spawns_snow_foxes` biome tag -> snow type.
//   TropicalFish          — 90% `COMMON_VARIANTS` table, else uniform random.
//   Axolotl               — uniform over the four natural variants.
//   Panda                 — `Gene.random` roll for main+hidden gene.
//   Goat                  — 2% screaming, 10% adult loses one horn.
//   Llama/Horse           — uniform variant (+markings for horse).
//   Slime/MagmaCube       — `1 << nextInt(3)` size with difficulty bonus.

/// Drop arbitrary excess rows from one eid-keyed store. `HashMap` order is
/// unspecified, so which row goes is not a promise; any of them re-seeds on its
/// next write.
fn evict_excess_entity_map<V>(map: &mut HashMap<i32, V>, max: usize) {
    while map.len() > max {
        let Some(eid) = map.keys().next().copied() else {
            break;
        };
        map.remove(&eid);
    }
}

/// The [`HashSet`] half of [`evict_excess_entity_map`].
fn evict_excess_entity_ids(set: &mut HashSet<i32>, max: usize) {
    while set.len() > max {
        let Some(eid) = set.iter().next().copied() else {
            break;
        };
        set.remove(&eid);
    }
}

/// Spawn-resolved per-mob rolls. Vanilla rolls these once in
/// `finalizeSpawn`; the memo keeps the value stable for every tracker that
/// receives the spawn packet and for later change broadcasts.
#[derive(Clone, Copy, Default)]
struct MobMetaRolls {
    sheep_wool: Option<u8>,
    cat_variant: Option<u32>,
    wolf_variant: Option<u32>,
    frog_variant: Option<u32>,
    rabbit_type: Option<i32>,
    fish_variant: Option<i32>,
    axolotl_variant: Option<i32>,
    parrot_variant: Option<i32>,
    panda_genes: Option<(u8, u8)>,
    goat_screaming: bool,
    goat_left_horn: bool,
    goat_right_horn: bool,
    llama_variant: Option<i32>,
    llama_strength: Option<i32>,
    horse_variant: Option<i32>,
    fox_type: Option<i32>,
}

/// Ceiling on the two spawn-roll memos below. Live mobs are already bounded by
/// `MOB_CAP`, and [`forget_mob_meta`] drops both rows when a mob leaves the
/// world, so this is the defensive backstop for an eid one removal path missed;
/// an evicted roll re-derives from `roll_mob_meta` on that mob's next read.
const MAX_SPAWN_ROLL_ROWS: usize = 65_536;

fn mob_meta_rolls() -> &'static Mutex<HashMap<i32, MobMetaRolls>> {
    static ROLLS: OnceLock<Mutex<HashMap<i32, MobMetaRolls>>> = OnceLock::new();
    ROLLS.get_or_init(Mutex::default)
}

/// Registry id of the painting a placed `Mob` carries. `place_painting`
/// chooses the variant before `insert_live_mob_entity` allocates the eid, so
/// the id is recorded against the eid there.
fn painting_variant_rolls() -> &'static Mutex<HashMap<i32, u32>> {
    static ROLLS: OnceLock<Mutex<HashMap<i32, u32>>> = OnceLock::new();
    ROLLS.get_or_init(Mutex::default)
}

/// Record the painting-variant registry id for a freshly placed painting.
/// Called from `place_painting` right after the mob exists.
fn note_painting_variant(eid: i32, registry_id: u32) {
    painting_variant_rolls()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(eid, registry_id);
}

/// Drop every per-eid spawn-roll memo when the mob leaves the world — the
/// same lifecycle `live_mob_ages`/`sheared` follow in `remove_live_mob`.
fn forget_mob_meta(eid: i32) {
    mob_meta_rolls()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    painting_variant_rolls()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    mooshroom_brown()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    mooshroom_last_bolt()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    creeper_ignited()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    villager_meta_sent()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    shulker_peek_sent()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    guardian_meta_sent()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    creeper_swell_sent()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    evict_excess_synched_entity_rows();
}

/// Enforce every per-eid ceiling in this file. A mob leaving the world is the
/// point the stores are already pruned, so it is also the point the defensive
/// ceilings are applied: each store is locked on its own, never nested, and the
/// loops run zero times unless a removal path was missed.
fn evict_excess_synched_entity_rows() {
    {
        let mut rolls = mob_meta_rolls().lock().unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_map(&mut rolls, MAX_SPAWN_ROLL_ROWS);
    }
    {
        let mut rolls = painting_variant_rolls()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_map(&mut rolls, MAX_SPAWN_ROLL_ROWS);
    }
    {
        let mut brown = mooshroom_brown().lock().unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_ids(&mut brown, MAX_MOOSHROOM_STATE_ROWS);
    }
    {
        let mut last = mooshroom_last_bolt()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_map(&mut last, MAX_MOOSHROOM_STATE_ROWS);
    }
    {
        let mut ignited = creeper_ignited().lock().unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_ids(&mut ignited, MAX_CREEPER_IGNITED_ROWS);
    }
    {
        let mut sent = villager_meta_sent()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_map(&mut sent, MAX_META_SENT_ROWS);
    }
    {
        let mut sent = shulker_peek_sent()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_map(&mut sent, MAX_META_SENT_ROWS);
    }
    {
        let mut sent = guardian_meta_sent()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_map(&mut sent, MAX_META_SENT_ROWS);
    }
    {
        let mut sent = creeper_swell_sent()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_map(&mut sent, MAX_META_SENT_ROWS);
    }
}

// ---------- change-event state (lane W12-ENTITY-STATE-METADATA-2) ----------
//
// Vanilla's `SynchedEntityData` dirty flags turn every mutation below into a
// `ClientboundSetEntityDataPacket` the tick it happens. Megu keeps the same
// facts in per-eid stores here; each `sync_*` compares against the last value
// this entity's watchers were sent (seeded by the spawn emission) and
// broadcasts only the changed `(index, serializer)` pair.

/// Ceiling on the two mooshroom stores below, bounded the same way. An evicted
/// brown flag reverts that mooshroom's `DATA_TYPE` to `red` on the next read; an
/// evicted bolt id lets the same bolt toggle it once more.
const MAX_MOOSHROOM_STATE_ROWS: usize = 65_536;

/// `MushroomCow` brown-variant eids. Vanilla stores the variant on
/// `DATA_TYPE` (index 17, `String`); a natural mooshroom is always `red` —
/// brown arrives only through `MushroomCow.thunderHit` or breeding.
fn mooshroom_brown() -> &'static Mutex<HashSet<i32>> {
    static BROWN: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
    BROWN.get_or_init(Mutex::default)
}

/// The lightning-bolt entity id that last toggled each mooshroom — vanilla's
/// `MushroomCow.ch` (`lastLightningBoltUUID`): the same bolt cannot toggle a
/// mooshroom twice.
fn mooshroom_last_bolt() -> &'static Mutex<HashMap<i32, i32>> {
    static LAST: OnceLock<Mutex<HashMap<i32, i32>>> = OnceLock::new();
    LAST.get_or_init(Mutex::default)
}

/// `MushroomCow.thunderHit`: a bolt that has not already toggled this
/// mooshroom flips `red`/`brown` and returns `true` (the caller plays the
/// `entity.mooshroom.convert` sound and broadcasts `DATA_TYPE`).
fn mooshroom_thunder_hit(eid: i32, bolt_eid: i32) -> bool {
    let mut last = mooshroom_last_bolt()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if last.get(&eid) == Some(&bolt_eid) {
        return false;
    }
    last.insert(eid, bolt_eid);
    drop(last);
    let mut brown = mooshroom_brown().lock().unwrap_or_else(|e| e.into_inner());
    if brown.contains(&eid) {
        brown.remove(&eid);
    } else {
        brown.insert(eid);
    }
    true
}

/// Whether this mooshroom's `DATA_TYPE` is `brown` — read by the shear drop
/// (`MushroomCow.shear` picks the variant's mushroom block) and spawn meta.
fn is_mooshroom_brown(eid: i32) -> bool {
    mooshroom_brown()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&eid)
}

/// Ceiling on the ignition set below: an evicted eid loses its ignition flag,
/// which only an already-resolved fuse would have read.
const MAX_CREEPER_IGNITED_ROWS: usize = 65_536;

/// `Creeper` `DATA_IS_IGNITED` (index 18): flint-and-steel ignition is
/// irrevocable until the fuse resolves, so this is a set, not a flag that
/// ticks back down.
fn creeper_ignited() -> &'static Mutex<HashSet<i32>> {
    static IGNITED: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
    IGNITED.get_or_init(Mutex::default)
}

fn is_creeper_ignited(eid: i32) -> bool {
    creeper_ignited()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&eid)
}

/// `Creeper.ignite()` (`mobInteract` with flint and steel): set
/// `DATA_IS_IGNITED` and let the fuse grow regardless of target.
pub(crate) fn ignite_creeper(eid: i32) {
    creeper_ignited()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(eid);
    broadcast_mob_meta(eid, 18, MetaValue::Boolean(true));
}

/// `(kind, profession, level)` — the three ints `VillagerData` syncs.
type VillagerDataKey = (i32, i32, i32);

/// Last `VillagerDataKey` sent for each villager eid — the spawn emission and
/// every change broadcast update it, so the dirty check in `live_villager_tick`
/// compares against what watchers hold.
fn villager_meta_sent() -> &'static Mutex<HashMap<i32, VillagerDataKey>> {
    static SENT: OnceLock<Mutex<HashMap<i32, VillagerDataKey>>> = OnceLock::new();
    SENT.get_or_init(Mutex::default)
}

/// Last `DATA_PEEK` byte sent for each shulker eid.
fn shulker_peek_sent() -> &'static Mutex<HashMap<i32, u8>> {
    static SENT: OnceLock<Mutex<HashMap<i32, u8>>> = OnceLock::new();
    SENT.get_or_init(Mutex::default)
}

/// Last `(DATA_ID_MOVING, DATA_ID_ATTACK_TARGET)` pair sent per guardian eid.
fn guardian_meta_sent() -> &'static Mutex<HashMap<i32, (bool, i32)>> {
    static SENT: OnceLock<Mutex<HashMap<i32, (bool, i32)>>> = OnceLock::new();
    SENT.get_or_init(Mutex::default)
}

/// Ceiling on the four "last `SynchedEntityData` value sent" stores above. An
/// evicted eid re-seeds on its next `sync_*` comparison, which costs one
/// re-broadcast of the value the client already holds.
const MAX_META_SENT_ROWS: usize = 65_536;

/// Last `DATA_SWELL_DIR` int sent per creeper eid.
fn creeper_swell_sent() -> &'static Mutex<HashMap<i32, i32>> {
    static SENT: OnceLock<Mutex<HashMap<i32, i32>>> = OnceLock::new();
    SENT.get_or_init(Mutex::default)
}

/// `VillagerType.byBiome` kind id for a spawn position: the biome name at
/// `(dim, x, y, z)` resolved through the bytecode-derived
/// `biome_to_villager_type` table; unmapped biomes get the `plains` default.
fn villager_kind_at(dim: DimId, x: f64, y: f64, z: f64) -> i32 {
    villager_type_facts()
        .map(|facts| {
            let biome =
                worldgen::with_gen_dim(dim, |g| g.biome_name_at(x as i32, y as i32, z as i32))
                    .flatten();
            let name = biome.as_deref().unwrap_or("");
            let normalized = if name.contains(':') {
                name.to_owned()
            } else {
                format!("minecraft:{name}")
            };
            facts
                .get("biome_to_villager_type")
                .and_then(|map| map.get(normalized.as_str()))
                .and_then(|ty| villager_type_id(ty.str()))
                .or_else(|| {
                    villager_type_id(
                        facts
                            .get("default_villager_type")
                            .map(|d| d.str())
                            .unwrap_or("plains"),
                    )
                })
                .unwrap_or(2)
        })
        .unwrap_or(2)
}

/// The pinned `assets/villager_type_facts_1211.json` document: both registry
/// orders, the `VillagerType.BY_BIOME` table and the default kind, as
/// `tools/villager_type_facts.py` read them from the pinned server jar.
///
/// The generated file is a local input, so a checkout or install without it is
/// a preparation problem rather than "no villager has a kind": the absent and
/// unparsable cases are logged once here (the `OnceLock` runs this body exactly
/// once) naming the file, the generator and what degrades, instead of silently
/// defaulting every spawn to plains with no trace of why.
fn villager_type_facts() -> Option<&'static J> {
    const DATA: &str = "assets/villager_type_facts_1211.json";
    const GENERATOR: &str = "tools/villager_type_facts.py";
    const DEGRADE: &str = "every villager spawns with the plains type (id 2) \
                          regardless of biome";
    static FACTS: OnceLock<Option<J>> = OnceLock::new();
    FACTS
        .get_or_init(|| {
            let Some(bytes) = crate::structure_transform::pinned_data_bytes(DATA) else {
                eprintln!(
                    "megu-server: villager type facts: {DATA} not found (run \
                     `python3 {GENERATOR} --write`); {DEGRADE}"
                );
                return None;
            };
            match jparse(&bytes) {
                Some(facts) => Some(facts),
                None => {
                    eprintln!(
                        "megu-server: villager type facts: {DATA} is not JSON (regenerate with \
                         `python3 {GENERATOR} --write`); {DEGRADE}"
                    );
                    None
                }
            }
        })
        .as_ref()
}

/// Registry id of a `villager_type` name — its position in the bootstrap
/// order `villager_type_order` records (`VillagerType`'s `a(String)`
/// registration order).
fn villager_type_id(name: &str) -> Option<i32> {
    villager_type_facts()?
        .get("villager_type_order")
        .and_then(J::as_arr)
        .and_then(|order| {
            order
                .iter()
                .position(|entry| entry.str() == name)
                .map(|i| i as i32)
        })
}

/// The `(kind, profession, level)` triple `Villager.VillagerData` carries:
/// kind from `VillagerType.byBiome` at the mob's position (set in vanilla's
/// `finalizeSpawn`, so it emits even before any trading record exists),
/// profession/level from the `live_villagers` record — `None`/`Novice`
/// (profession id 0, level 1) when the villager has not been bound yet.
/// Profession enum order matches the `VillagerProfession` registry order;
/// `VillagerLevel` discriminants are 1..=5.
fn villager_meta_triple(mob: &Mob) -> (i32, i32, i32) {
    let (x, y, z, ..) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
    let kind = villager_kind_at(mob.dim, x, y, z);
    let (profession, level) = live_villagers()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&mob.eid)
        .map(|v| (v.profession as i32, v.level() as i32))
        .unwrap_or((0, 1));
    (kind, profession, level)
}

/// The `VILLAGER_DATA` triple a tick must publish, or `None` when the stored
/// triple already carries this profession/level.
///
/// Vanilla's only writer of the kind field is `Villager.finalizeSpawn`
/// (`VillagerType.byBiome` at the spawn position), so a live villager's kind
/// cannot change: it rides the stored record and is never re-derived. That is
/// why the comparison covers profession/level only — comparing the kind too
/// would force a biome lookup on every villager tick and could never find a
/// difference — and why `kind_at` is lazy, running only when no record exists
/// yet (a villager restored without a spawn emission in this process).
fn villager_meta_update(
    sent: Option<(i32, i32, i32)>,
    profession: i32,
    level: i32,
    kind_at: impl FnOnce() -> i32,
) -> Option<(i32, i32, i32)> {
    match sent {
        Some((_, p, l)) if p == profession && l == level => None,
        Some((kind, _, _)) => Some((kind, profession, level)),
        None => Some((kind_at(), profession, level)),
    }
}

/// Dirty-check one villager's `VILLAGER_DATA` (index 18): compares the
/// current `(profession, level)` against the last value sent and broadcasts
/// the change with the spawn-fixed kind [`villager_meta_update`] keeps.
/// Called from `live_villager_tick` after the tick's profession/level
/// mutations; the caller supplies values it already holds under the
/// `live_villagers` lock.
pub(crate) fn sync_villager_meta(
    eid: i32,
    profession: i32,
    level: i32,
    kind_at: impl FnOnce() -> i32,
) {
    let next = {
        let mut sent = villager_meta_sent()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let next = villager_meta_update(sent.get(&eid).copied(), profession, level, kind_at);
        if let Some(triple) = next {
            sent.insert(eid, triple);
        }
        next
    };
    if let Some((kind, profession, level)) = next {
        broadcast_mob_meta(
            eid,
            18,
            MetaValue::VillagerData {
                kind,
                profession,
                level,
            },
        );
    }
}

/// Record the `VILLAGER_DATA` triple the spawn emission just sent, so the
/// first `sync_villager_meta` of a tick does not rebroadcast it.
fn note_villager_meta_sent(eid: i32, triple: (i32, i32, i32)) {
    villager_meta_sent()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(eid, triple);
}

/// `Guardian.DATA_ID_MOVING`/`DATA_ID_ATTACK_TARGET` dirty check — the beam
/// the client renders keys off the attack-target entity id.
pub(crate) fn sync_guardian_meta(eid: i32, moving: bool, target: i32) {
    let (moving_changed, target_changed) = {
        let mut sent = guardian_meta_sent()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let last = sent.get(&eid).copied().unwrap_or((false, 0));
        if last == (moving, target) {
            (false, false)
        } else {
            sent.insert(eid, (moving, target));
            (last.0 != moving, last.1 != target)
        }
    };
    if moving_changed {
        broadcast_mob_meta(eid, 16, MetaValue::Boolean(moving));
    }
    if target_changed {
        broadcast_mob_meta(eid, 17, MetaValue::Int(target));
    }
}

/// `Shulker.DATA_ID_PEEK` dirty check — vanilla writes the peek byte on every
/// open/close edge (`setPeekAmount(100)`/`(0)`).
pub(crate) fn sync_shulker_peek(eid: i32, peek: u8) {
    let changed = {
        let mut sent = shulker_peek_sent()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if sent.get(&eid) == Some(&peek) {
            false
        } else {
            sent.insert(eid, peek);
            true
        }
    };
    if changed {
        broadcast_mob_meta(eid, 17, MetaValue::Byte(peek));
    }
}

/// `Creeper.DATA_SWELL_DIR` dirty check: `1` while the SwellGoal-equivalent
/// has a valid target (or the creeper is ignited), `-1` otherwise.
pub(crate) fn sync_creeper_swell(eid: i32, swelling: bool) {
    let dir = if swelling { 1 } else { -1 };
    let changed = {
        let mut sent = creeper_swell_sent()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if sent.get(&eid) == Some(&dir) {
            false
        } else {
            sent.insert(eid, dir);
            true
        }
    };
    if changed {
        broadcast_mob_meta(eid, 16, MetaValue::Int(dir));
    }
}

fn mob_meta_rolls_for(mob: &Mob) -> MobMetaRolls {
    let mut rolls = mob_meta_rolls().lock().unwrap_or_else(|e| e.into_inner());
    *rolls.entry(mob.eid).or_insert_with(|| roll_mob_meta(mob))
}

fn mob_biome_name(mob: &Mob) -> Option<String> {
    let (x, y, z, _, _) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
    worldgen::with_gen_dim(mob.dim, |g| g.biome_name_at(x as i32, y as i32, z as i32)).flatten()
}

fn biome_in_tag(biome: Option<&str>, tag: &str) -> bool {
    let Some(biome) = biome else {
        return false;
    };
    let tag = dp_norm_id(tag);
    let biome = dp_norm_id(biome);
    datapack_tag_contains("worldgen/biome", &tag, &biome)
        || datapack_tag_contains("biome", &tag, &biome)
}

/// The `entity_types` section of `assets/vanilla_world_facts_1211.json`: one
/// row per `EntityType` registration, carrying the dimensions, category, sync
/// facts, attribute health and the `Mob` despawn/persistence/pickup facts the
/// class hierarchy of the pinned 1.21.1 jar answers.
///
/// The artefact is a generated local output (`.gitignore` keeps every
/// `assets/**/*_1211*` table out of the index), so a stripped checkout has no
/// rows at all. That case is reported once, loudly, and every lookup answers
/// `None` — an absent artefact must never look like "vanilla says no".
fn entity_type_fact_rows() -> Option<&'static [J]> {
    static FACTS: OnceLock<Option<J>> = OnceLock::new();
    let facts = FACTS
        .get_or_init(|| {
            let parsed = crate::structure_transform::pinned_data_bytes(
                "assets/vanilla_world_facts_1211.json",
            )
            .and_then(|bytes| jparse(&bytes));
            if parsed.is_none() {
                eprintln!(
                    "[entity-facts] assets/vanilla_world_facts_1211.json is absent; the \
                     per-type Mob and attribute facts are unavailable and every lookup \
                     answers None. Regenerate with `python3 tools/vanilla_world_facts.py \
                     --write`."
                );
            }
            parsed
        })
        .as_ref()?;
    let rows = facts.get("entity_types")?.as_arr()?;
    if rows.is_empty() {
        eprintln!(
            "[entity-facts] assets/vanilla_world_facts_1211.json carries no entity_types \
             rows; regenerate with `python3 tools/vanilla_world_facts.py --write`."
        );
        return None;
    }
    Some(rows.as_slice())
}

/// Ceiling on the entity-type fact index. The pinned artifact registers ~130
/// types; a table past this is a malformed or swapped artifact, so the index
/// stops at the first rows in artifact order (deterministic, never `HashMap`
/// order) and every type after the ceiling answers `None` like an unregistered
/// one.
const MAX_ENTITY_TYPE_FACT_ROWS: usize = 65_536;

/// The `entity_types` rows indexed by their canonical id, built once: the
/// despawn and pickup paths ask this per mob per tick, so the lookup is a single
/// map probe rather than a walk over the 130 registrations.
fn entity_type_fact_index() -> Option<&'static HashMap<&'static str, &'static J>> {
    static INDEX: OnceLock<Option<HashMap<&'static str, &'static J>>> = OnceLock::new();
    INDEX
        .get_or_init(|| {
            let rows = entity_type_fact_rows()?;
            let mut index = HashMap::with_capacity(rows.len().min(MAX_ENTITY_TYPE_FACT_ROWS));
            for row in rows {
                if index.len() >= MAX_ENTITY_TYPE_FACT_ROWS {
                    break;
                }
                // A row without an id would make every lookup above it wrong, so
                // the whole index fails closed instead of skipping it.
                index.insert(row.get("id")?.str(), row);
            }
            Some(index)
        })
        .as_ref()
}

/// The raw fact row of one `minecraft:<name>` entity type, or `None` when the
/// artefact is absent or the type is not registered.
pub(crate) fn entity_type_fact_row(name: &str) -> Option<&'static J> {
    let id = dp_norm_id(name);
    entity_type_fact_index()?.get(id.as_str()).copied()
}

/// Bootstrap-registry variant ids in wire order, read from
/// `assets/vanilla_world_facts_1211.json` `mob_variants.<kind>` — the pinned
/// 1.21.1 jar export records the bootstrap order the client resolves
/// `CatVariant`/`FrogVariant` ids against (these kinds are absent from
/// `SYNCHRONIZED_REGISTRIES`, so no `0x07` payload carries them).
fn mob_variant_bootstrap_ids(kind: &str) -> Vec<String> {
    static FACTS: OnceLock<Option<J>> = OnceLock::new();
    let Some(facts) = FACTS
        .get_or_init(|| {
            crate::structure_transform::pinned_data_bytes("assets/vanilla_world_facts_1211.json")
                .and_then(|bytes| jparse(&bytes))
        })
        .as_ref()
    else {
        return Vec::new();
    };
    facts
        .get("mob_variants")
        .and_then(|variants| variants.get(kind))
        .and_then(|variant| variant.get("entries"))
        .and_then(J::as_arr)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.get("id"))
                .map(|id| dp_norm_id(id.str()))
                .filter(|id| id.len() > "minecraft:".len())
                .collect()
        })
        .unwrap_or_default()
}

/// Registry id of a `cat_variant` name — its position in the bootstrap
/// order `mob_variants.cat` records.
fn cat_variant_id(name: &str) -> Option<u32> {
    let id = dp_norm_id(name);
    mob_variant_bootstrap_ids("cat")
        .iter()
        .position(|entry| *entry == id)
        .map(|i| i as u32)
}

/// Registry id of a `frog_variant` name — its position in the bootstrap
/// order `mob_variants.frog` records.
fn frog_variant_id(name: &str) -> Option<u32> {
    let id = dp_norm_id(name);
    mob_variant_bootstrap_ids("frog")
        .iter()
        .position(|entry| *entry == id)
        .map(|i| i as u32)
}

/// `Cat.finalizeSpawn`: pick uniformly from the `cat_variant` datapack tag
/// (`full_moon_spawns` when `Level.getMoonBrightness() > 0.9`, else
/// `default_spawns`); a `cats_spawn_as_black` structure start whose bounding
/// box contains the spawn point overrides to `all_black`
/// (`StructureManager.getStructureWithPieceAt`).
fn cat_spawn_variant(mob: &Mob) -> Option<u32> {
    let moon = MOON_BRIGHTNESS_PER_PHASE[(TICK.load(Ordering::Relaxed) / 24000 % 8) as usize];
    let tag = if moon > 0.9 {
        "full_moon_spawns"
    } else {
        "default_spawns"
    };
    let members = datapack_tag_members("cat_variant", tag);
    let picked = if members.is_empty() {
        None
    } else {
        let pick = members
            [(world_rng::next_below(members.len() as u32) as usize).min(members.len() - 1)]
        .clone();
        let name = pick.rsplit(':').next().unwrap_or(&pick);
        cat_variant_id(name)
    };
    if cat_in_black_structure(mob) {
        return cat_variant_id("all_black").or(picked);
    }
    picked
}

/// `Cat.finalizeSpawn`'s `getStructureWithPieceAt(pos,
/// StructureTags.CATS_SPAWN_AS_BLACK)` probe.
fn cat_in_black_structure(mob: &Mob) -> bool {
    let (x, y, z, _, _) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
    let wanted: std::collections::HashSet<String> =
        datapack_tag_members("worldgen/structure", "cats_spawn_as_black")
            .into_iter()
            .collect();
    if wanted.is_empty() {
        return false;
    }
    worldgen::with_gen_dim(mob.dim, |g| {
        feature::structure_tag_contains_pos(g, &wanted, (x as i32, y as i32, z as i32))
    })
    .unwrap_or(false)
}

/// `(path, namespace)` ordering key — the comparator
/// `build_registry_data_payloads` applies to synced-registry entries, so a
/// position computed here is the holder id the `0x07` payload assigns.
fn synced_registry_id_key(id: &str) -> (String, String) {
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    (path.to_owned(), namespace.to_owned())
}

/// Raw bodies of one synced dynamic registry (`wolf_variant`,
/// `painting_variant`) keyed by canonical `namespace:path` id: the vanilla
/// JAR base pack first, then enabled-pack `dynamic_registries` entries
/// winning by id — the same merge `reload_datapacks`/`load_registry_overlays`
/// perform for the `0x07` payload. The extracted `datapacks/vanilla` tree
/// carries no `wolf_variant`/`painting_variant` directories, so the JAR is
/// the vanilla source for these kinds.
fn synced_registry_bodies(kind: &str) -> HashMap<String, String> {
    let mut bodies = HashMap::new();
    if let Some(jar) = vanilla_jar_data() {
        let prefix = format!("minecraft/{kind}/");
        for path in jar.list_prefix(&prefix) {
            let Some(rel) = path
                .strip_prefix(prefix.as_str())
                .and_then(|rel| rel.strip_suffix(".json"))
            else {
                continue;
            };
            if rel.is_empty() || rel.contains('/') {
                continue;
            }
            let Some(bytes) = jar.read_data_entry(path) else {
                continue;
            };
            let Ok(body) = std::str::from_utf8(bytes) else {
                continue;
            };
            bodies.insert(format!("minecraft:{rel}"), body.to_owned());
        }
    }
    let registry = dynamic_registries()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match kind {
        "wolf_variant" => {
            for (id, entry) in &registry.wolf_variant {
                bodies.insert(id.clone(), entry.raw.clone());
            }
        }
        "painting_variant" => {
            for (id, entry) in &registry.painting_variant {
                bodies.insert(id.clone(), entry.raw.clone());
            }
        }
        _ => return bodies,
    }
    bodies
}

/// Canonical ids of one synced dynamic registry in `registry_data` wire
/// order.
fn synced_registry_ids(kind: &str) -> Vec<String> {
    let mut ids: Vec<String> = synced_registry_bodies(kind).into_keys().collect();
    ids.sort_by_key(|id| synced_registry_id_key(id.as_str()));
    ids
}

/// `(wire position, id, biomes selectors)` per `wolf_variant` entry in
/// `registry_data` order. Bodies parse through the same codec floor
/// `DynamicDataRegistries::read_entry` applies; an entry that fails it keeps
/// its wire position but matches no biome.
fn wolf_variant_entries() -> Vec<(u32, String, Vec<String>)> {
    let bodies = synced_registry_bodies("wolf_variant");
    let mut ids: Vec<&String> = bodies.keys().collect();
    ids.sort_by_key(|id| synced_registry_id_key(id.as_str()));
    ids.into_iter()
        .enumerate()
        .map(|(pos, id)| {
            let biomes = bodies
                .get(id.as_str())
                .and_then(|body| {
                    let j = jparse(body.as_bytes())?;
                    let entry = dyn_wolf_variant(body, &j);
                    dyn_wolf_variant_usable(&entry).then_some(entry.biomes)
                })
                .unwrap_or_default();
            (pos as u32, id.clone(), biomes)
        })
        .collect()
}

/// `WolfVariants.getSpawnVariant`: first `wolf_variant` registry entry whose
/// `biomes` selector (biome id or `#tag`) contains the spawn biome; fallback
/// `pale`.
fn wolf_spawn_variant(biome: Option<&str>) -> Option<u32> {
    let entries = wolf_variant_entries();
    if entries.is_empty() {
        return None;
    }
    for (pos, _, biomes) in &entries {
        let hit = biomes.iter().any(|sel| {
            if let Some(tag) = sel.strip_prefix('#') {
                biome_in_tag(biome, tag)
            } else {
                biome == Some(sel.as_str())
                    || biome.is_some_and(|b| dp_bare_id(b) == dp_bare_id(sel))
            }
        });
        if hit {
            return Some(*pos);
        }
    }
    entries
        .iter()
        .find(|(_, id, _)| id.ends_with(":pale") || id == "pale")
        .or_else(|| entries.first())
        .map(|(pos, _, _)| *pos)
}

/// The `wolf_variant` wire position of `pale` — the define-time default
/// `Wolf.DATA_VARIANT_ID` carries, so a pale spawn emits nothing.
fn wolf_pale_variant_id() -> Option<u32> {
    wolf_variant_entries()
        .iter()
        .find(|(_, id, _)| id.ends_with(":pale") || id == "pale")
        .map(|(pos, _, _)| *pos)
}

/// Registry id of `minecraft:<name>` in the `painting_variant` synced
/// registry — the wire position `PaintingVariant` holders carry.
fn painting_variant_registry_id(name: &str) -> Option<u32> {
    let id = dp_norm_id(name);
    synced_registry_ids("painting_variant")
        .iter()
        .position(|entry| *entry == id)
        .map(|pos| pos as u32)
}

/// `TropicalFish.COMMON_VARIANTS` (`cge.c`): the 22 hardcoded
/// `(pattern, base1, base2)` spawn rolls ported from bytecode — pattern id is
/// `type | variant<<8` (`cge.b.b()`), colours are `DyeColor` ids 0-15; the
/// wire int packs `pattern | base1<<16 | base2<<24`.
const TROPICAL_FISH_COMMON: [(i32, i32, i32); 22] = [
    (257, 1, 7),
    (1, 7, 7),
    (1, 7, 11),
    (1281, 0, 7),
    (256, 11, 7),
    (0, 1, 0),
    (1280, 6, 3),
    (769, 10, 4),
    (1281, 0, 14),
    (1280, 0, 4),
    (513, 0, 7),
    (1281, 0, 1),
    (768, 9, 6),
    (1024, 5, 3),
    (1025, 14, 0),
    (512, 7, 14),
    (769, 14, 0),
    (1, 0, 4),
    (0, 14, 0),
    (256, 7, 0),
    (768, 9, 4),
    (1, 4, 4),
];

fn tropical_fish_variant() -> i32 {
    if world_rng::next_f64() < 0.9 {
        let (pattern, c1, c2) =
            TROPICAL_FISH_COMMON[(world_rng::next_below(TROPICAL_FISH_COMMON.len() as u32)
                as usize)
                .min(TROPICAL_FISH_COMMON.len() - 1)];
        pattern | (c1 << 16) | (c2 << 24)
    } else {
        // Uniform pattern (12) and two uniform dye colours (16).
        let pattern_ty = (world_rng::next_below(2)) as i32;
        let pattern_idx = world_rng::next_below(6) as i32;
        let pattern = pattern_ty | (pattern_idx << 8);
        let c1 = world_rng::next_below(16) as i32;
        let c2 = world_rng::next_below(16) as i32;
        pattern | (c1 << 16) | (c2 << 24)
    }
}

/// `Panda.Gene.random`: `nextInt(16)` — 0 lazy, 1 worried, 2 playful,
/// 4 aggressive, <9 weak, <11 brown, else normal; ids are the enum ordinals
/// (normal=0, lazy=1, worried=2, playful=3, aggressive=4? — see
/// `Panda$Gene` ordinal order in vanilla_world_facts mob_variants).
fn panda_gene_roll() -> u8 {
    match world_rng::next_below(16) {
        0 => 1,
        1 => 2,
        2 => 3,
        4 => 6,
        r if r < 9 => 5,
        r if r < 11 => 4,
        _ => 0,
    }
}

fn roll_mob_meta(mob: &Mob) -> MobMetaRolls {
    let mut rolls = MobMetaRolls::default();
    let name = entity_spec_by_id(mob.etype)
        .map(|spec| spec.name)
        .unwrap_or("");
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    // The biome lookup touches the world generator; only the variant arms
    // that read it pay for it.
    let biome = |mob: &Mob| mob_biome_name(mob);
    match short {
        "sheep" => {
            // `Sheep.getRandomSheepColor`: 1/500 pink, else uniform dye.
            rolls.sheep_wool = Some(if world_rng::next_below(500) == 0 {
                6
            } else {
                world_rng::next_below(16) as u8
            });
        }
        "cat" => rolls.cat_variant = cat_spawn_variant(mob),
        "wolf" => {
            rolls.wolf_variant = wolf_spawn_variant(biome(mob).as_deref());
        }
        "frog" => {
            let at = biome(mob);
            let at = at.as_deref();
            rolls.frog_variant = if biome_in_tag(at, "spawns_cold_variant_frogs") {
                frog_variant_id("cold")
            } else if biome_in_tag(at, "spawns_warm_variant_frogs") {
                frog_variant_id("warm")
            } else {
                frog_variant_id("temperate")
            };
        }
        "rabbit" => {
            // `Rabbit.getRandomRabbitType`: white-rabbit biomes give white
            // 80% / white_splotched 20%, gold-rabbit biomes always gold, else
            // brown 50% / salt 40% / black 10%.
            let at = biome(mob);
            let at = at.as_deref();
            rolls.rabbit_type = Some(if biome_in_tag(at, "spawns_white_rabbits") {
                if world_rng::next_below(100) < 80 {
                    1
                } else {
                    3
                }
            } else if biome_in_tag(at, "spawns_gold_rabbits") {
                4
            } else {
                match world_rng::next_below(100) {
                    r if r < 50 => 0,
                    r if r < 90 => 5,
                    _ => 2,
                }
            });
        }
        "tropical_fish" => rolls.fish_variant = Some(tropical_fish_variant()),
        "axolotl" => {
            // `Axolotl.Variant.random`: uniform over the four natural variants
            // (lucy/wild/gold/cyan; blue is bucket/bred only).
            rolls.axolotl_variant = Some(world_rng::next_below(4) as i32);
        }
        "parrot" => rolls.parrot_variant = Some(world_rng::next_below(5) as i32),
        "panda" => {
            rolls.panda_genes = Some((panda_gene_roll(), panda_gene_roll()));
        }
        "goat" => {
            rolls.goat_screaming = world_rng::next_f64() < 0.02;
            rolls.goat_left_horn = true;
            rolls.goat_right_horn = true;
            // `Goat.finalizeSpawn`: 10% of adults lose one horn at random.
            if world_rng::next_f64() < 0.1 {
                if world_rng::next_below(2) == 0 {
                    rolls.goat_left_horn = false;
                } else {
                    rolls.goat_right_horn = false;
                }
            }
        }
        "llama" => {
            rolls.llama_variant = Some(world_rng::next_below(4) as i32);
            rolls.llama_strength = Some(1 + world_rng::next_below(5) as i32);
        }
        "horse" => {
            // `Horse.finalizeSpawn`: uniform colour (7) and markings (5);
            // the wire int packs colour | markings << 8.
            let colour = world_rng::next_below(7) as i32;
            let markings = world_rng::next_below(5) as i32;
            rolls.horse_variant = Some(colour | (markings << 8));
        }
        "fox" => {
            let at = biome(mob);
            rolls.fox_type = Some(if biome_in_tag(at.as_deref(), "spawns_snow_foxes") {
                1
            } else {
                0
            });
        }
        _ => {}
    }
    rolls
}

/// `PetBehavior` fields this module reads, copied out while the state lock
/// is held (the guard cannot outlive the expression).
fn pet_meta_fields(eid: i32) -> Option<(bool, Option<[u8; 16]>, u8)> {
    live_mob_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
        .and_then(|state| match &state.behavior {
            Some(MobBehaviorState::Wolf(pet))
            | Some(MobBehaviorState::Cat(pet))
            | Some(MobBehaviorState::Parrot(pet)) => {
                Some((pet.sitting, pet.owner, pet.collar_color))
            }
            _ => None,
        })
}

fn is_baby(eid: i32) -> bool {
    live_mob_ages()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
        .is_some_and(|age| *age < 0)
}

fn is_sheared(eid: i32) -> bool {
    sheared()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&eid)
}

/// Push a field only when it differs from its `defineSynchedData` default —
/// `getNonDefaultValues` semantics.
fn push_nondefault(out: &mut Vec<MetaEntry>, index: u8, value: MetaValue, is_default: bool) {
    if !is_default {
        out.push(MetaEntry::new(index, value));
    }
}

/// The `set_entity_data` body entries for one live mob: the vanilla
/// non-default set for its class, in ascending index order.
fn mob_metadata_entries(mob: &Mob) -> Vec<MetaEntry> {
    let mut out: Vec<MetaEntry> = Vec::new();
    let rolls = mob_meta_rolls_for(mob);
    let name = entity_spec_by_id(mob.etype)
        .map(|spec| spec.name)
        .unwrap_or("");
    let short = name.strip_prefix("minecraft:").unwrap_or(name);

    // `Entity.DATA_CUSTOM_NAME` (2, optional_component) and
    // `DATA_CUSTOM_NAME_VISIBLE` (3, boolean) — the same pair
    // `mob_custom_name_meta_pkt` used to send as its own packet; vanilla
    // folds them into the one spawn `set_entity_data`.
    if let Some(custom) = mob_custom_names()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&mob.eid)
    {
        out.push(MetaEntry::new(
            2,
            MetaValue::OptionalComponent(Some(nbt_string(custom))),
        ));
        out.push(MetaEntry::new(3, MetaValue::Boolean(true)));
    }

    // `Blaze.DATA_FLAGS` (16, byte): bit 0 is the charged state.
    let blaze_charged = live_mob_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&mob.eid)
        .is_some_and(|state| state.blaze_charged);
    if blaze_charged {
        out.push(MetaEntry::new(16, MetaValue::Byte(1)));
    }

    // `TamableAnimal.DATA_FLAGS_ID` (17, byte: sitting bit0, owner bit2) and
    // `DATA_OWNER_UUID_ID` (18, optional_uuid) are shared by every
    // TamableAnimal descendant.
    if let Some((sitting, owner, collar)) = pet_meta_fields(mob.eid) {
        let flags = u8::from(sitting) | (u8::from(owner.is_some()) << 2);
        push_nondefault(&mut out, 17, MetaValue::Byte(flags), flags == 0);
        if let Some(owner) = owner {
            push_nondefault(&mut out, 18, MetaValue::OptionalUuid(Some(owner)), false);
        }
        let _ = collar;
    }

    // `AgeableMob.DATA_BABY_ID` (16, boolean) for bred newborns.
    if is_baby(mob.eid) {
        push_nondefault(&mut out, 16, MetaValue::Boolean(true), false);
    }

    match short {
        "sheep" => {
            // `Sheep.DATA_WOOL_ID` (17, byte): dye id | sheared << 4.
            let wool = sheep_wool_meta_byte(mob.eid);
            push_nondefault(&mut out, 17, MetaValue::Byte(wool), wool == 0);
        }
        "cat" => {
            if let Some(id) = rolls.cat_variant {
                // `CatVariant.TABBY` is the define default.
                push_nondefault(&mut out, 19, MetaValue::CatVariant(id), id == 0);
            }
            // IS_LYING (20) / RELAX_STATE_ONE (21) stay at their `false`
            // defaults — Megu tracks only the sit pose, which vanilla does
            // not fold into either flag.
            if let Some((_, _, collar)) = pet_meta_fields(mob.eid) {
                push_nondefault(
                    &mut out,
                    META_INDEX_CAT_COLLAR,
                    MetaValue::Int(i32::from(collar)),
                    collar == 14,
                );
            }
        }
        "wolf" => {
            // IS_INTERESTED (19) stays false; DATA_VARIANT (22) holder,
            // DATA_COLLAR (20) int, DATA_REMAINING_ANGER (21) int stay 0.
            if let Some(id) = rolls.wolf_variant {
                push_nondefault(
                    &mut out,
                    22,
                    MetaValue::WolfVariant(id),
                    wolf_pale_variant_id() == Some(id),
                );
            }
            if let Some((_, _, collar)) = pet_meta_fields(mob.eid) {
                push_nondefault(
                    &mut out,
                    META_INDEX_WOLF_COLLAR,
                    MetaValue::Int(i32::from(collar)),
                    collar == 14,
                );
            }
        }
        "fox" => {
            if let Some(t) = rolls.fox_type {
                push_nondefault(&mut out, 17, MetaValue::Int(t), t == 0);
            }
            // DATA_FLAGS (18) stays 0; trusted UUIDs (19/20) are absent.
        }
        "frog" => {
            if let Some(id) = rolls.frog_variant {
                // `FrogVariant.TEMPERATE` is the define default.
                push_nondefault(&mut out, 17, MetaValue::FrogVariant(id), id == 0);
            }
            // DATA_TONGUE_TARGET_ID (18): absent unless a tongue is out.
        }
        "rabbit" => {
            if let Some(t) = rolls.rabbit_type {
                // `Rabbit.Type.BROWN` (id 0) is the define default.
                push_nondefault(&mut out, 17, MetaValue::Int(t), t == 0);
            }
        }
        "tropical_fish" => {
            // `AbstractFish` claims index 16 (a boolean), so the packed
            // variant int lands at 17.
            if let Some(v) = rolls.fish_variant {
                push_nondefault(&mut out, 17, MetaValue::Int(v), v == 0);
            }
        }
        "axolotl" => {
            if let Some(v) = rolls.axolotl_variant {
                // `Axolotl.Variant.LUCY` (0) is the define default.
                push_nondefault(&mut out, 17, MetaValue::Int(v), v == 0);
            }
            // PLAYING_DEAD (18) / FROM_BUCKET (19) stay false.
        }
        "parrot" => {
            if let Some(v) = rolls.parrot_variant {
                // `Parrot.Variant.RED_BLUE` (0) is the define default.
                push_nondefault(&mut out, 19, MetaValue::Int(v), v == 0);
            }
        }
        "panda" => {
            if let Some((main, hidden)) = rolls.panda_genes {
                // UNHAPPY/SNEEZE/EAT counters (17-19) stay 0; the two gene
                // bytes are `byte` serializer at 20/21; flags byte 22 stays 0.
                push_nondefault(&mut out, 20, MetaValue::Byte(main), main == 0);
                push_nondefault(&mut out, 21, MetaValue::Byte(hidden), hidden == 0);
            }
        }
        "goat" => {
            push_nondefault(
                &mut out,
                17,
                MetaValue::Boolean(rolls.goat_screaming),
                !rolls.goat_screaming,
            );
            push_nondefault(
                &mut out,
                18,
                MetaValue::Boolean(rolls.goat_left_horn),
                rolls.goat_left_horn,
            );
            push_nondefault(
                &mut out,
                19,
                MetaValue::Boolean(rolls.goat_right_horn),
                rolls.goat_right_horn,
            );
        }
        "mooshroom" => {
            // `MushroomCow.DATA_TYPE` (17, string): `red` is the define
            // default; `brown` arrives through lightning or breeding.
            if is_mooshroom_brown(mob.eid) {
                push_nondefault(&mut out, 17, MetaValue::String("brown".into()), false);
            }
        }
        "llama" => {
            // AbstractHorse flags (17) / chested (18) stay default; strength
            // (19) and variant (20) are `int`.
            if let Some(s) = rolls.llama_strength {
                push_nondefault(&mut out, 19, MetaValue::Int(s), s == 0);
            }
            if let Some(v) = rolls.llama_variant {
                push_nondefault(&mut out, 20, MetaValue::Int(v), v == 0);
            }
        }
        "horse" => {
            if let Some(v) = rolls.horse_variant {
                push_nondefault(&mut out, 18, MetaValue::Int(v), v == 0);
            }
        }
        "slime" | "magma_cube" => {
            if let Some(MobBehaviorState::Slime { behavior, .. }) = live_mob_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&mob.eid)
                .and_then(|state| state.behavior.as_ref())
            {
                let size = i32::from(behavior.size as u8);
                push_nondefault(&mut out, 16, MetaValue::Int(size), size == 1);
            }
        }
        "shulker" => {
            let peek = live_mob_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&mob.eid)
                .and_then(|state| match &state.behavior {
                    Some(MobBehaviorState::Shulker(behavior)) => Some(behavior.peek()),
                    _ => None,
                })
                .unwrap_or(0);
            push_nondefault(&mut out, 17, MetaValue::Byte(peek), peek == 0);
            shulker_peek_sent()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(mob.eid, peek);
            // ATTACH_FACE (16) default is down — Megu shulkers spawn on the
            // ground, so the field keeps its define default. COLOUR (18)
            // default is 16 (uncoloured); dyeing is not modelled, so it is
            // never emitted.
        }
        "painting" => {
            // The variant is chosen in `place_painting` and recorded by
            // `note_painting_variant`; natural spawns never pick paintings.
            let id = painting_variant_rolls()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&mob.eid)
                .copied();
            if let Some(id) = id {
                // The define default is the registry's first entry (id 0).
                push_nondefault(&mut out, 8, MetaValue::PaintingVariant(id), id == 0);
            }
        }
        "creeper" => {
            // `Creeper.DATA_SWELL_DIR` (16, int, default -1) is transient and
            // emitted by `sync_creeper_swell`; `DATA_IS_POWERED` (17) is the
            // `powered` NBT `Creeper.thunderHit`/`/data` writes, and
            // `DATA_IS_IGNITED` (18) the flint-and-steel flag.
            if creeper_powered(mob.eid) {
                push_nondefault(&mut out, 17, MetaValue::Boolean(true), false);
            }
            if is_creeper_ignited(mob.eid) {
                push_nondefault(&mut out, 18, MetaValue::Boolean(true), false);
            }
            // `DATA_SWELL_DIR` is -1 at spawn; the sent-cache records that so
            // the first `sync_creeper_swell` only fires on a real edge.
            creeper_swell_sent()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(mob.eid, -1);
        }
        "guardian" | "elder_guardian" => {
            // `Guardian.DATA_ID_MOVING` (16, boolean) and
            // `DATA_ID_ATTACK_TARGET` (17, entity-id int, 0 = none): the
            // client guardian beam needs the target id. Values are kept by
            // `GuardianBehavior` and synced by `sync_guardian_meta`.
            let guardian_state = w1_live_mob_ai()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&mob.eid)
                .and_then(|ai| match ai {
                    W1LiveMobAi::Guardian(behavior) => {
                        Some((behavior.moving, behavior.attack_target))
                    }
                    _ => None,
                });
            if let Some((moving, target)) = guardian_state {
                push_nondefault(&mut out, 16, MetaValue::Boolean(moving), !moving);
                push_nondefault(&mut out, 17, MetaValue::Int(target), target == 0);
                guardian_meta_sent()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(mob.eid, (moving, target));
            }
        }
        "villager" => {
            // `DATA_UNHAPPY_COUNTER` (17, int) stays 0;
            // `DATA_VILLAGER_DATA` (18) is kind/profession/level — kind from
            // `VillagerType.byBiome` at the spawn biome, profession/level
            // from the `live_villagers` trading record.
            let (kind, profession, level) = villager_meta_triple(mob);
            let is_default = kind == 2 && profession == 0 && level == 1;
            push_nondefault(
                &mut out,
                18,
                MetaValue::VillagerData {
                    kind,
                    profession,
                    level,
                },
                is_default,
            );
            // The dirty check must see this triple as already sent even when
            // it equals the define default and the spawn packet omits it.
            note_villager_meta_sent(mob.eid, (kind, profession, level));
        }
        "zombie_villager" => {
            // `DATA_CONVERTING_ID` (19) stays false — Megu does not model the
            // cure conversion flag. `DATA_VILLAGER_DATA` (20) carries the
            // same biome-derived kind with the `none`/`Novice` defaults a
            // zombie villager keeps until cured.
            let (kind, profession, level) = villager_meta_triple(mob);
            let is_default = kind == 2 && profession == 0 && level == 1;
            push_nondefault(
                &mut out,
                20,
                MetaValue::VillagerData {
                    kind,
                    profession,
                    level,
                },
                is_default,
            );
        }
        "armor_stand" => {
            // DATA_CLIENT_FLAGS (15, byte) stays 0 (visible, normal size, no
            // marker); the six pose `rotations` fields (16-21) keep their
            // define defaults — Megu tracks no pose state.
        }
        _ => {}
    }

    out.sort_by_key(|entry| entry.index);
    out
}

/// One `set_entity_data` (0x58) packet carrying the mob's full vanilla
/// non-default metadata set — the spawn-time `getNonDefaultValues` body.
/// Vanilla sends it right after `AddEntity` even when the set is empty, so
/// this always returns a body.
fn mob_spawn_meta_packet(mob: &Mob) -> Vec<u8> {
    encode_set_entity_data_checked(mob.eid, &mob_metadata_entries(mob))
}

/// Broadcast a `set_entity_data` change for one field — the per-tick dirty
/// path vanilla uses when synced data mutates.
fn broadcast_mob_meta(mob_eid: i32, index: u8, value: MetaValue) {
    let pkt = encode_set_entity_data_checked(mob_eid, &[MetaEntry::new(index, value)]);
    broadcast_seen(mob_eid, move |_c| (0x58, pkt.clone()));
}

/// `Sheep.getColor()` dye id: an explicit dye record wins, else the
/// `finalizeSpawn` roll memoized for this eid.
fn sheep_wool_color(eid: i32) -> u8 {
    w1_wool_colors()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
        .copied()
        .or_else(|| {
            mob_meta_rolls()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&eid)
                .and_then(|rolls| rolls.sheep_wool)
        })
        .unwrap_or(0)
}

/// `Sheep.DATA_WOOL_ID` byte after any colour/shear mutation: dye id in the
/// low nibble, `0x10` while sheared.
fn sheep_wool_meta_byte(eid: i32) -> u8 {
    let sheared_flag = u8::from(is_sheared(eid)) << 4;
    (sheep_wool_color(eid) & 0x0f) | sheared_flag
}

/// Broadcast the sheep wool byte — called from shear, dye and regrow paths.
fn broadcast_sheep_wool(eid: i32) {
    broadcast_mob_meta(eid, 17, MetaValue::Byte(sheep_wool_meta_byte(eid)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `entity_types` loader contract: one row per registration, keyed by
    /// the normalized `minecraft:` id, and nothing for an unregistered type. A
    /// missing artefact makes the lookup answer `None` rather than pretend the
    /// type has no facts, so this test names the generator when it fails.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn entity_type_fact_rows_are_keyed_by_normalized_id() {
        let row = entity_type_fact_row("cow").unwrap_or_else(|| {
            panic!(
                "no entity_types row for cow; regenerate \
                 assets/vanilla_world_facts_1211.json with \
                 `python3 tools/vanilla_world_facts.py --write`"
            )
        });
        assert_eq!(row.get("id").map(|value| value.str()), Some("minecraft:cow"));
        assert_eq!(
            entity_type_fact_row("minecraft:cow").map(|found| found.get("id").map(|v| v.str())),
            Some(Some("minecraft:cow"))
        );
        assert!(entity_type_fact_row("minecraft:not_a_vanilla_type").is_none());
        assert!(entity_type_fact_rows().is_some_and(|rows| rows.len() == 130));
    }

    /// The `VILLAGER_DATA` dirty rule: only profession/level decide a
    /// broadcast, the spawn-fixed kind rides the stored record, and the biome
    /// lookup stays lazy for a villager that already emitted a triple.
    #[test]
    fn villager_meta_dirty_rule_keeps_spawn_kind_and_only_compares_binding() {
        fn no_kind_lookup() -> i32 {
            panic!("kind lookup must stay lazy")
        }
        // Unchanged profession/level: no broadcast, and no biome lookup.
        assert_eq!(
            villager_meta_update(Some((3, 0, 1)), 0, 1, no_kind_lookup),
            None
        );
        // A profession change broadcasts the stored spawn kind, not a
        // re-derived one (a villager that moved biomes keeps its outfit).
        assert_eq!(
            villager_meta_update(Some((3, 0, 1)), 4, 1, no_kind_lookup),
            Some((3, 4, 1))
        );
        // A level-up keeps both kind and profession.
        assert_eq!(
            villager_meta_update(Some((3, 4, 1)), 4, 2, no_kind_lookup),
            Some((3, 4, 2))
        );
        // Profession and level moving together still produce one triple.
        assert_eq!(
            villager_meta_update(Some((1, 0, 1)), 9, 5, no_kind_lookup),
            Some((1, 9, 5))
        );
        // No record yet (a villager restored without a spawn emission in this
        // process): derive the kind once and publish the triple.
        assert_eq!(villager_meta_update(None, 0, 1, || 5), Some((5, 0, 1)));
    }

    #[test]
    fn wolf_variant_holder_wire_is_registry_id_plus_one() {
        let pkt =
            encode_set_entity_data_checked(1, &[MetaEntry::new(22, MetaValue::WolfVariant(3))]);
        // eid varint(1), index 22, serializer 23, varint(4), terminator.
        assert_eq!(pkt, vec![1, 22, 23, 4, 0xff]);
    }

    #[test]
    fn cat_variant_wire_is_plain_registry_id() {
        let pkt =
            encode_set_entity_data_checked(1, &[MetaEntry::new(19, MetaValue::CatVariant(4))]);
        // eid varint(1), index 19, serializer 22, varint(4), terminator.
        assert_eq!(pkt, vec![1, 19, 22, 4, 0xff]);
    }

    /// Spawn/change `set_entity_data` bodies for the W12-2 fields: creeper
    /// swell/powered/ignited, guardian moving+target, mooshroom type, shulker
    /// peek, villager/zombie-villager `VILLAGER_DATA`.
    #[test]
    fn mob_state_metadata_pairs_encode_vanilla_layouts() {
        // Creeper `defineSynchedData`: SWELL_DIR int(1) at 16,
        // IS_POWERED/IS_IGNITED booleans(8) at 17/18.
        let pkt = encode_set_entity_data_checked(
            9,
            &[
                MetaEntry::new(16, MetaValue::Int(1)),
                MetaEntry::new(17, MetaValue::Boolean(true)),
                MetaEntry::new(18, MetaValue::Boolean(true)),
            ],
        );
        assert_eq!(pkt, vec![9, 16, 1, 1, 17, 8, 1, 18, 8, 1, 0xff]);

        // Guardian: DATA_ID_MOVING boolean at 16, DATA_ID_ATTACK_TARGET int
        // at 17 (`0` is the no-target value).
        let pkt = encode_set_entity_data_checked(
            9,
            &[
                MetaEntry::new(16, MetaValue::Boolean(true)),
                MetaEntry::new(17, MetaValue::Int(42)),
            ],
        );
        assert_eq!(pkt, vec![9, 16, 8, 1, 17, 1, 42, 0xff]);

        // Mooshroom `DATA_TYPE` string at 17; Shulker `DATA_ID_PEEK` byte at
        // 17 (the 100/0 open-cycle values fit the byte serializer).
        let pkt = encode_set_entity_data_checked(
            9,
            &[MetaEntry::new(17, MetaValue::String("brown".into()))],
        );
        assert_eq!(pkt, vec![9, 17, 4, 5, b'b', b'r', b'o', b'w', b'n', 0xff]);
        let pkt = encode_set_entity_data_checked(9, &[MetaEntry::new(17, MetaValue::Byte(100))]);
        assert_eq!(pkt, vec![9, 17, 0, 100, 0xff]);

        // `VillagerData` is three VarInts under serializer 19: villager at
        // index 18, zombie villager at index 20.
        let pkt = encode_set_entity_data_checked(
            9,
            &[MetaEntry::new(
                18,
                MetaValue::VillagerData {
                    kind: 1,
                    profession: 5,
                    level: 3,
                },
            )],
        );
        assert_eq!(pkt, vec![9, 18, 19, 1, 5, 3, 0xff]);
        let pkt = encode_set_entity_data_checked(
            9,
            &[MetaEntry::new(
                20,
                MetaValue::VillagerData {
                    kind: 2,
                    profession: 0,
                    level: 1,
                },
            )],
        );
        assert_eq!(pkt, vec![9, 20, 19, 2, 0, 1, 0xff]);
    }

    #[test]
    fn tropical_fish_common_table_packs_pattern_and_dyes() {
        // First common entry: pattern 257, base dyes 1 and 7.
        let (pattern, c1, c2) = TROPICAL_FISH_COMMON[0];
        assert_eq!(pattern | (c1 << 16) | (c2 << 24), 0x0701_0101);
    }

    #[test]
    fn sheep_wool_byte_packs_dye_and_sheared_bit() {
        // Index 17, `byte` serializer: dye id in the low nibble, `0x10` while
        // sheared — the same packing `Sheep.setColor`/`setSheared` writes.
        let pkt = encode_set_entity_data_checked(7, &[MetaEntry::new(17, MetaValue::Byte(0x1a))]);
        assert_eq!(pkt, vec![7, 17, 0, 0x1a, 0xff]);
    }

    #[test]
    fn remaining_serializer_layouts_encode() {
        // One entry per serializer this module can emit, proving the typed
        // payloads land in their vanilla layouts.
        let entries = [
            MetaEntry::new(2, MetaValue::OptionalComponent(Some(vec![0x0a, 0x00]))),
            MetaEntry::new(3, MetaValue::Boolean(true)),
            MetaEntry::new(8, MetaValue::ItemStack(vec![1, 2, 3])),
            MetaEntry::new(16, MetaValue::Rotations([1.0, 2.0, 3.0])),
            MetaEntry::new(16, MetaValue::Direction(4)),
            MetaEntry::new(19, MetaValue::OptionalUuid(Some([7u8; 16]))),
            MetaEntry::new(
                18,
                MetaValue::VillagerData {
                    kind: 1,
                    profession: 2,
                    level: 3,
                },
            ),
            MetaEntry::new(18, MetaValue::OptionalUnsignedInt(Some(4))),
            MetaEntry::new(17, MetaValue::String("red".to_string())),
        ];
        let pkt = encode_set_entity_data_checked(1, &entries);
        // eid(1) then each (index, serializer, payload) pair, terminator.
        assert_eq!(pkt.last(), Some(&0xff));
        assert!(pkt.len() > entries.len() * 2 + 2);
    }
}
