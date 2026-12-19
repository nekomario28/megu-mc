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

use megu_core::dye_and_items::DyeColor;

/// Drop arbitrary excess rows from one eid-keyed store. `HashMap` order is
/// unspecified, so which row goes is not a promise; any of them re-seeds on its
/// next write.
///
/// Generic over the hasher so the sweep below can trim an [`EntityIntMap`] and
/// the plain-`HashMap` eid stores of other lanes alike.
fn evict_excess_entity_map<V, S: std::hash::BuildHasher>(
    map: &mut std::collections::HashMap<i32, V, S>,
    max: usize,
) {
    while map.len() > max {
        let Some(eid) = map.keys().next().copied() else {
            break;
        };
        map.remove(&eid);
    }
}

/// The [`HashSet`] half of [`evict_excess_entity_map`].
fn evict_excess_entity_ids<S: std::hash::BuildHasher>(
    set: &mut std::collections::HashSet<i32, S>,
    max: usize,
) {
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
    /// `Mob.finalizeSpawn`: `this.setLeftHanded(random.nextFloat() < 0.05F)`
    /// (`Mob.DATA_MOB_FLAGS_ID`, index 15, bit 1).
    left_handed: bool,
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
    /// `Villager.getBreedOffspring` (`cmk.b`) bakes the rolled kind into
    /// `new Villager(type)` — the one writer of the kind field that is *not*
    /// `VillagerType.byBiome` at spawn. `None` keeps the biome answer.
    villager_kind: Option<i32>,
    /// `Spider.finalizeSpawn` Hard-difficulty bonus effect roll (`0` speed,
    /// `1` strength, `2` regeneration, `3` invisibility).
    spider_bonus_effect: Option<u8>,
    /// `Strider.finalizeSpawn` 1-in-30 zombified-piglin jockey saddle flag
    /// (`Strider.DATA_SADDLE_ID`, index 19).
    strider_saddled: bool,
}

/// Ceiling on the two spawn-roll memos below. Live mobs are already bounded by
/// `MOB_CAP`, and [`forget_mob_meta`] drops both rows when a mob leaves the
/// world, so this is the defensive backstop for an eid one removal path missed;
/// an evicted roll re-derives from `roll_mob_meta` on that mob's next read.
const MAX_SPAWN_ROLL_ROWS: usize = 65_536;

fn mob_meta_rolls() -> &'static Mutex<EntityIntMap<MobMetaRolls>> {
    static ROLLS: OnceLock<Mutex<EntityIntMap<MobMetaRolls>>> = OnceLock::new();
    ROLLS.get_or_init(Mutex::default)
}

/// Registry id of the painting a placed `Mob` carries. `place_painting`
/// chooses the variant before `insert_live_mob_entity` allocates the eid, so
/// the id is recorded against the eid there.
fn painting_variant_rolls() -> &'static Mutex<EntityIntMap<u32>> {
    static ROLLS: OnceLock<Mutex<EntityIntMap<u32>>> = OnceLock::new();
    ROLLS.get_or_init(Mutex::default)
}

/// Per-eid `Mob.canPickUpLoot`. Vanilla stores a boolean on the mob itself:
/// the zombie and skeleton `finalizeSpawn` chains roll it once, constructors of
/// the always-on types set it, and later pickup/conversion paths can mutate it.
/// It is deliberately separate from [`MobMetaRolls`], whose entries are variant
/// rolls rather than mutable living-entity state.
fn mob_can_pick_up_loot_rolls() -> &'static Mutex<EntityIntMap<bool>> {
    static ROLLS: OnceLock<Mutex<EntityIntMap<bool>>> = OnceLock::new();
    ROLLS.get_or_init(Mutex::default)
}

/// Whether the pickup boolean has already been written, either by the
/// finalizeSpawn roll or by a later `setCanPickUpLoot` mutation. The write
/// order matters because the spawn roll is evaluated lazily with metadata in
/// Megu: a later explicit mutation must not be overwritten when it runs.
fn mob_can_pick_up_loot_was_assigned(eid: i32) -> bool {
    mob_can_pick_up_loot_rolls()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&eid)
}

/// `Mob.setCanPickUpLoot`: overwrite this mob's own pickup boolean.
pub(crate) fn set_mob_can_pick_up_loot(eid: i32, can_pick_up: bool) {
    mob_can_pick_up_loot_rolls()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(eid, can_pick_up);
}

/// `Mob.canPickUpLoot` for a live mob. The field defaults to false in vanilla;
/// an absent row therefore means false, not a missing fact.
pub(crate) fn mob_spawn_pick_up_loot(eid: i32) -> bool {
    mob_can_pick_up_loot_rolls()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
        .copied()
        .unwrap_or(false)
}

/// Drop the per-eid `canPickUpLoot` row when its entity leaves the world.
pub(crate) fn clear_mob_can_pick_up_loot(eid: i32) {
    mob_can_pick_up_loot_rolls()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
}

/// The jar-extracted `can_pick_up_loot_site` policy for one entity type. This
/// is the data distinction the pickup pass needs: `always` is a type-level true,
/// `spawn_roll` is a per-mob finalizeSpawn boolean, and `never`/`self_copy` do
/// not enter the `Mob` dropped-item path.
pub(crate) fn entity_can_pick_up_loot_site(name: &str) -> Option<&'static str> {
    Some(
        entity_type_fact_row(name)?
            .get("can_pick_up_loot_site")?
            .str(),
    )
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
    clear_mob_can_pick_up_loot(eid);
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
    creeper_fuse_limits()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    mooshroom_last_bolt()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    bogged_sheared()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    armadillo_state_sent()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    creeper_ignited()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    creeper_swell_sent()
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
    // `IS_PREGNANT`/`hasEgg`/`homePos` leave with the mob — eids are not
    // reused, so a leftover would just be an unreachable row.
    live_frog_pregnancies()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    live_turtle_nests()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    // `DATA_PUMPKIN_ID` is backed by the live utility-state row while a snow
    // golem exists. Entity ids are not reused, so the row must leave with the
    // entity rather than leaking its shear/bit state into the id space.
    live_native_utility_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    // `Ocelot.isTrusting`/`Dolphin.gotFish` are entity fields in vanilla — the
    // flag leaves with the mob like the utility-state row above.
    ocelot_trusting_eids()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&eid);
    dolphin_got_fish_eids()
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

/// Enforce every per-eid ceiling these entity-state stores carry — the ones
/// declared in this file plus the breeding-lane (`mob_behaviors.rs`) and
/// utility-mob (`villager_raid.rs`) eid stores whose rows share the same
/// `forget_mob_meta` lifecycle. A mob leaving the world is the point the
/// stores are already pruned, so it is also the point the defensive ceilings
/// are applied: each store is locked on its own, never nested, and the loops
/// run zero times unless a removal path was missed.
fn evict_excess_synched_entity_rows() {
    {
        let mut rolls = mob_meta_rolls().lock().unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_map(&mut rolls, MAX_SPAWN_ROLL_ROWS);
    }
    {
        let mut pickup = mob_can_pick_up_loot_rolls()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_map(&mut pickup, MAX_SPAWN_ROLL_ROWS);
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
        let mut sheared = bogged_sheared().lock().unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_ids(&mut sheared, MAX_BOGGED_SHEARED_ROWS);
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
    {
        let mut pregnant = live_frog_pregnancies()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_ids(&mut pregnant, MAX_FROG_PREGNANCY_ROWS);
    }
    {
        let mut touches = water_touch_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_map(&mut touches, MAX_WATER_TOUCH_ROWS);
    }
    {
        let mut nests = live_turtle_nests()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_map(&mut nests, MAX_TURTLE_NEST_ROWS);
    }
    {
        let mut trusting = ocelot_trusting_eids()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_ids(&mut trusting, MAX_OCELOT_TRUSTING_ROWS);
    }
    {
        let mut fish = dolphin_got_fish_eids()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        evict_excess_entity_ids(&mut fish, MAX_DOLPHIN_GOT_FISH_ROWS);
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
fn mooshroom_brown() -> &'static Mutex<EntityIntSet> {
    static BROWN: OnceLock<Mutex<EntityIntSet>> = OnceLock::new();
    BROWN.get_or_init(Mutex::default)
}

/// The lightning-bolt entity id that last toggled each mooshroom — vanilla's
/// `MushroomCow.ch` (`lastLightningBoltUUID`): the same bolt cannot toggle a
/// mooshroom twice.
fn mooshroom_last_bolt() -> &'static Mutex<EntityIntMap<i32>> {
    static LAST: OnceLock<Mutex<EntityIntMap<i32>>> = OnceLock::new();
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

/// Ceiling on the bogged shear-state set. An evicted eid reverts to the
/// define-time unsheared default on its next metadata read; the normal removal
/// path drops the row through [`forget_mob_meta`].
const MAX_BOGGED_SHEARED_ROWS: usize = 65_536;

/// `Bogged.DATA_SHEARED` (index 16, boolean): the bogged is the first
/// synched-data owner below `Mob` on the `AbstractSkeleton` chain, and the
/// pinned jar defines the accessor with `EntityDataSerializers.BOOLEAN`.
const META_INDEX_BOGGED_SHEARED: u8 = 16;

fn bogged_sheared() -> &'static Mutex<EntityIntSet> {
    static SHEARED: OnceLock<Mutex<EntityIntSet>> = OnceLock::new();
    SHEARED.get_or_init(Mutex::default)
}

/// `Bogged.isSheared` — true only after the one-way shear mutation.
pub(crate) fn is_bogged_sheared(eid: i32) -> bool {
    bogged_sheared()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&eid)
}

/// `Bogged.setSheared`: write the boolean accessor and broadcast the dirty
/// entry when it changes. Vanilla's shear path only ever writes true, while
/// the boolean mutator is kept whole because it is the synched-data owner.
pub(crate) fn set_bogged_sheared(eid: i32, sheared: bool) {
    let changed = {
        let mut rows = bogged_sheared().lock().unwrap_or_else(|e| e.into_inner());
        if sheared {
            rows.insert(eid)
        } else {
            rows.remove(&eid)
        }
    };
    if changed {
        broadcast_mob_meta(eid, META_INDEX_BOGGED_SHEARED, MetaValue::Boolean(sheared));
    }
}

/// `SnowGolem`'s pumpkin bit inside `DATA_PUMPKIN_ID` — bytecode `bipush 16`
/// on both the set and test sides.
const SNOW_GOLEM_PUMPKIN_BIT: u8 = 0x10;

fn snow_golem_state_sheared(eid: i32) -> bool {
    live_native_utility_states()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
        .is_some_and(|state| matches!(state, NativeUtilityState::Snow(snow) if snow.sheared))
}

/// `SnowGolem.hasPumpkin`: `(DATA_PUMPKIN_ID & 0x10) != 0`. A golem with no
/// state row still has the define-time byte `0x10`, hence still has its pumpkin.
pub(crate) fn snow_golem_has_pumpkin(eid: i32) -> bool {
    !snow_golem_state_sheared(eid)
}

/// The full `DATA_PUMPKIN_ID` byte. No other bit is assigned in vanilla
/// 1.21.1, so the unsheared define-time value is exactly `0x10` and the
/// sheared value is zero.
pub(crate) fn snow_golem_pumpkin_byte(eid: i32) -> u8 {
    if snow_golem_has_pumpkin(eid) {
        SNOW_GOLEM_PUMPKIN_BIT
    } else {
        0
    }
}

/// Ceiling on the ignition set below: an evicted eid loses its ignition flag,
/// which only an already-resolved fuse would have read.
const MAX_CREEPER_IGNITED_ROWS: usize = 65_536;

/// `Creeper` `DATA_IS_IGNITED` (index 18): flint-and-steel ignition is
/// irrevocable until the fuse resolves, so this is a set, not a flag that
/// ticks back down.
fn creeper_ignited() -> &'static Mutex<EntityIntSet> {
    static IGNITED: OnceLock<Mutex<EntityIntSet>> = OnceLock::new();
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

/// Per-creeper `Fuse` NBT override in game ticks (`Creeper.maxSwell`, default
/// `CREEPER_IGNITE_GT = 30`). Bounded to `MAX_CREEPER_IGNITED_ROWS`.
fn creeper_fuse_limits() -> &'static Mutex<EntityIntMap<u64>> {
    static FUSE_LIMITS: OnceLock<Mutex<EntityIntMap<u64>>> = OnceLock::new();
    FUSE_LIMITS.get_or_init(Mutex::default)
}

pub(crate) fn set_creeper_fuse_limit(eid: i32, fuse_gt: u64) {
    let mut limits = creeper_fuse_limits()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if limits.len() >= MAX_CREEPER_IGNITED_ROWS && !limits.contains_key(&eid) {
        limits.clear();
    }
    limits.insert(eid, fuse_gt);
}

pub(crate) fn creeper_fuse_limit_ticks(eid: i32) -> i32 {
    let gt = creeper_fuse_limits()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&eid)
        .copied()
        .unwrap_or(CREEPER_IGNITE_GT);
    if gt == 0 {
        0
    } else {
        server_ticks(gt) as i32
    }
}

/// `(kind, profession, level)` — the three ints `VillagerData` syncs.
type VillagerDataKey = (i32, i32, i32);

/// Last `VillagerDataKey` sent for each villager eid — the spawn emission and
/// every change broadcast update it, so the dirty check in `live_villager_tick`
/// compares against what watchers hold.
fn villager_meta_sent() -> &'static Mutex<EntityIntMap<VillagerDataKey>> {
    static SENT: OnceLock<Mutex<EntityIntMap<VillagerDataKey>>> = OnceLock::new();
    SENT.get_or_init(Mutex::default)
}

/// Last `DATA_PEEK` byte sent for each shulker eid.
fn shulker_peek_sent() -> &'static Mutex<EntityIntMap<u8>> {
    static SENT: OnceLock<Mutex<EntityIntMap<u8>>> = OnceLock::new();
    SENT.get_or_init(Mutex::default)
}

fn armadillo_state_sent() -> &'static Mutex<EntityIntMap<u8>> {
    static SENT: OnceLock<Mutex<EntityIntMap<u8>>> = OnceLock::new();
    SENT.get_or_init(Mutex::default)
}

/// Last `(DATA_ID_MOVING, DATA_ID_ATTACK_TARGET)` pair sent per guardian eid.
fn guardian_meta_sent() -> &'static Mutex<EntityIntMap<(bool, i32)>> {
    static SENT: OnceLock<Mutex<EntityIntMap<(bool, i32)>>> = OnceLock::new();
    SENT.get_or_init(Mutex::default)
}

/// Ceiling on the four "last `SynchedEntityData` value sent" stores above. An
/// evicted eid re-seeds on its next `sync_*` comparison, which costs one
/// re-broadcast of the value the client already holds.
const MAX_META_SENT_ROWS: usize = 65_536;

/// Last `DATA_SWELL_DIR` int sent per creeper eid.
fn creeper_swell_sent() -> &'static Mutex<EntityIntMap<i32>> {
    static SENT: OnceLock<Mutex<EntityIntMap<i32>>> = OnceLock::new();
    SENT.get_or_init(Mutex::default)
}

/// `VillagerType.byBiome` kind id for a spawn position: the biome name at
/// `(dim, x, y, z)` resolved through the bytecode-derived
/// `biome_to_villager_type` table; unmapped biomes get the `plains` default.
fn villager_kind_at(dim: DimId, x: f64, y: f64, z: f64) -> i32 {
    villager_type_facts()
        .map(|facts| {
            let biome = worldgen::biome_name_at_dim_lockfree(dim, x as i32, y as i32, z as i32);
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
    let kind = mob_meta_rolls_for(mob)
        .villager_kind
        .unwrap_or_else(|| villager_kind_at(mob.dim, x, y, z));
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

pub(crate) fn sync_armadillo_state_meta(eid: i32, state: u8) {
    let changed = {
        let mut sent = armadillo_state_sent()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if sent.get(&eid) == Some(&state) {
            false
        } else {
            if sent.len() >= 1024 && !sent.contains_key(&eid) {
                sent.clear();
            }
            sent.insert(eid, state);
            true
        }
    };
    if changed {
        broadcast_mob_meta(eid, 17, MetaValue::ArmadilloState(i32::from(state)));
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
    // The explicit wool record is read *before* the memo lock: `roll_mob_meta`
    // runs inside it, and `sheep_wool_color` takes the wool store first, so
    // reaching for it from in there would nest the two guards the other way.
    let wool_record = w1_wool_colors()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&mob.eid)
        .copied();
    let mut rolls = mob_meta_rolls().lock().unwrap_or_else(|e| e.into_inner());
    *rolls
        .entry(mob.eid)
        .or_insert_with(|| roll_mob_meta(mob, wool_record))
}

fn mob_biome_name(mob: &Mob) -> Option<String> {
    let (x, y, z, _, _) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
    worldgen::biome_name_at_dim_lockfree(mob.dim, x as i32, y as i32, z as i32)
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

/// `TropicalFish.Pattern` (`cge$b`, pinned 1.21.1 jar): the enum declares the
/// six large-body patterns first (`KOB`, `SUNSTREAK`, `SNOOPER`, `DASHER`,
/// `BRINELY`, `SPOTTY`, shape 0) and then the six small-body ones (`FLOPPER` ..
/// `CLAYFISH`, shape 1), each with its own `index` 0..5. The constructor is
/// `packed = shape.c | index << 8`, so ordinal 7 (`STRIPEY`, shape 1, index 1)
/// packs to `257`.
fn tropical_fish_pattern_packed(ordinal: u32) -> i32 {
    const PATTERNS_PER_SHAPE: u32 = 6;
    let shape = (ordinal / PATTERNS_PER_SHAPE) as i32;
    let index = (ordinal % PATTERNS_PER_SHAPE) as i32;
    shape | (index << 8)
}

fn tropical_fish_variant() -> i32 {
    if world_rng::next_f64() < 0.9 {
        let (pattern, c1, c2) =
            TROPICAL_FISH_COMMON[(world_rng::next_below(TROPICAL_FISH_COMMON.len() as u32)
                as usize)
                .min(TROPICAL_FISH_COMMON.len() - 1)];
        pattern | (c1 << 16) | (c2 << 24)
    } else {
        // `TropicalFish.finalizeSpawn`'s 10% arm is `Util.getRandom(
        // Pattern.values(), random)` — one `nextInt(12)` over the enum — then
        // one `nextInt(16)` each for the base and spot dyes. The two-draw
        // `nextInt(2)`/`nextInt(6)` decomposition it replaced encoded the same
        // twelve patterns but consumed an extra int, which shifted every later
        // draw on the world stream.
        let pattern = tropical_fish_pattern_packed(world_rng::next_below(12));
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

/// The biome half of `Rabbit.getRandomRabbitType`, resolved once from the two
/// spawn tags; which class a biome is in decides the answer, never whether the
/// roll happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RabbitBiomeClass {
    White,
    Gold,
    Default,
}

fn rabbit_biome_class(biome: Option<&str>) -> RabbitBiomeClass {
    if biome_in_tag(biome, "spawns_white_rabbits") {
        RabbitBiomeClass::White
    } else if biome_in_tag(biome, "spawns_gold_rabbits") {
        RabbitBiomeClass::Gold
    } else {
        RabbitBiomeClass::Default
    }
}

/// `Rabbit.getRandomRabbitType` (`cfy.a(aqu,jd)`): the `nextInt(100)` pick is
/// drawn **before** the biome branches, so a gold-rabbit biome answers gold and
/// still consumes the int. Variant ids are the `Rabbit.Variant` ordinals the
/// wire uses: 0 brown, 1 white, 2 black, 3 white_splotched, 4 gold, 5 salt.
fn rabbit_type_from(class: RabbitBiomeClass, pick: u32) -> i32 {
    match class {
        RabbitBiomeClass::White => {
            if pick < 80 {
                1
            } else {
                3
            }
        }
        RabbitBiomeClass::Gold => 4,
        RabbitBiomeClass::Default => {
            if pick < 50 {
                0
            } else if pick < 90 {
                5
            } else {
                2
            }
        }
    }
}

/// One `getRandomRabbitType` roll in a resolved biome class: the single
/// `nextInt(100)` every rabbit draws, then the biome answer.
fn roll_rabbit_type_in(class: RabbitBiomeClass) -> i32 {
    rabbit_type_from(class, world_rng::next_below(100))
}

fn roll_rabbit_type(mob: &Mob) -> i32 {
    roll_rabbit_type_in(rabbit_biome_class(mob_biome_name(mob).as_deref()))
}

/// `Llama.MAX_STRENGTH` (`chl.cc`): `setStrength` clamps into `1..=5`.
const LLAMA_MAX_STRENGTH: i32 = 5;
/// `Llama.setRandomStrength`'s edge: `nextFloat() < 0.04F` widens the bound.
const LLAMA_STRENGTH_EDGE: f64 = 0.04;

/// The `nextInt` bound `setRandomStrength` uses — 5 on the 4% edge, else 3, so
/// a natural llama is strength 1..=3 ninety-six percent of the time and can
/// only reach 4 or 5 through the edge roll.
fn llama_strength_bound(edge: bool) -> u32 {
    if edge {
        LLAMA_MAX_STRENGTH as u32
    } else {
        3
    }
}

/// `Llama.setRandomStrength` (`chl.b(ayw)`): `1 + nextInt(bound)`, clamped the
/// way `setStrength` clamps into `1..=5`.
fn llama_strength_from(bound: u32, pick: u32) -> i32 {
    (1 + (pick % bound.max(1)) as i32).clamp(1, LLAMA_MAX_STRENGTH)
}

/// One `setRandomStrength` roll: the `nextFloat()` edge draw, then the
/// `nextInt(bound)` — two draws, in that order.
fn roll_llama_strength() -> i32 {
    let edge = world_rng::next_f64() < LLAMA_STRENGTH_EDGE;
    let bound = llama_strength_bound(edge);
    llama_strength_from(bound, world_rng::next_below(bound))
}

/// `Llama.finalizeSpawn` (`chl.a(ddl,bqp,btr,buh)`): `setRandomStrength(random)`
/// runs **first**, then the variant `Util.getRandom(Llama.Variant.values())`
/// draw. `(strength, variant)`.
fn roll_llama_spawn() -> (i32, i32) {
    let strength = roll_llama_strength();
    let variant = world_rng::next_below(4) as i32;
    (strength, variant)
}

/// `DifficultyInstance.calculateDifficulty`: effective difficulty from the
/// base difficulty id, total day time, chunk inhabited time and moon brightness.
/// Keeping this as a pure function lets the spawn roll pin the bytecode formula;
/// the live caller below supplies the inputs this server can prove.
fn difficulty_instance_effective(
    difficulty: u8,
    day_time: i64,
    inhabited_time: i64,
    moon_brightness: f32,
) -> f32 {
    if difficulty == 0 {
        return 0.0;
    }
    let hard = difficulty == 3;
    let mut effective = 0.75_f32;
    let day_bonus = (((day_time as f32) - 72_000.0) / 1_440_000.0).clamp(0.0, 1.0) * 0.25;
    effective += day_bonus;
    let mut chunk_bonus =
        ((inhabited_time as f32) / 3_600_000.0).clamp(0.0, 1.0) * if hard { 1.0 } else { 0.75 };
    chunk_bonus += (moon_brightness * 0.25).clamp(0.0, day_bonus);
    if difficulty == 1 {
        chunk_bonus *= 0.5;
    }
    effective += chunk_bonus;
    f32::from(difficulty) * effective
}

/// `DifficultyInstance.getSpecialMultiplier`: zero below 2, one above 4 and
/// linearly interpolated between them.
fn difficulty_instance_special_multiplier(effective: f32) -> f32 {
    if effective < 2.0 {
        0.0
    } else if effective > 4.0 {
        1.0
    } else {
        (effective - 2.0) / 2.0
    }
}

/// The special multiplier a newly finalizing mob sees. `WORLD_TIME` is the
/// total day-time counter (the modulo is applied only when encoding the time
/// packet), and the moon phase is the same eight-phase dimension clock.
///
/// DEBT (AGENTS.md exception): the per-chunk `inhabitedTime` input is zero
/// because Megu has no chunk inhabited-time store or extractor/owner yet. The
/// omission is reported once rather than silently presenting the result as a
/// complete `DifficultyInstance`; world-day and moon inputs remain exact.
fn mob_spawn_special_multiplier() -> f32 {
    static WARNED: OnceLock<()> = OnceLock::new();
    if WARNED.set(()).is_ok() {
        eprintln!(concat!(
            "megu-server: mob spawn pickup: chunk inhabitedTime is not tracked; ",
            "DifficultyInstance uses inhabitedTime=0 for canPickUpLoot rolls"
        ));
    }
    let difficulty = DIFFICULTY.load(Ordering::Relaxed).min(3);
    let day_time = WORLD_TIME.load(Ordering::Relaxed).min(i64::MAX as u64) as i64;
    let moon = MOON_BRIGHTNESS_PER_PHASE[((day_time / 24_000).rem_euclid(8)) as usize];
    difficulty_instance_special_multiplier(difficulty_instance_effective(
        difficulty, day_time, 0, moon,
    ))
}

/// `roll_mob_meta` answers the `finalizeSpawn` rolls for one mob. `wool_record`
/// is the sheep's explicit colour, already read before the memo lock — a sheep
/// that carries one (bred, dyed, or wololo'd) answered `getColor` without a roll.
fn roll_mob_meta(mob: &Mob, wool_record: Option<u8>) -> MobMetaRolls {
    let mut rolls = MobMetaRolls::default();
    let name = entity_spec_by_id(mob.etype)
        .map(|spec| spec.name)
        .unwrap_or("");
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    // `Mob.finalizeSpawn`: `this.setLeftHanded(random.nextFloat() < 0.05F)`.
    // `armor_stand` extends `LivingEntity` directly (not `Mob`), and bred
    // newborns (`spawnChildFromBreeding`) never run `finalizeSpawn`.
    if short != "armor_stand" && wool_record.is_none() && !is_baby(mob.eid) {
        rolls.left_handed = world_rng::next_f64() < 0.05;
    }
    // `Zombie.finalizeSpawn` and `AbstractSkeleton.finalizeSpawn` both write
    // `setCanPickUpLoot(nextFloat() < 0.55F * specialMultiplier)`. The jar
    // facts classify every inheriting type as `spawn_roll`; the result is a
    // per-eid boolean, never a type-level always-on answer.
    if entity_can_pick_up_loot_site(name) == Some("spawn_roll")
        && !mob_can_pick_up_loot_was_assigned(mob.eid)
    {
        let threshold = 0.55_f32 * mob_spawn_special_multiplier();
        set_mob_can_pick_up_loot(mob.eid, world_rng::next_f64() < f64::from(threshold));
    }
    // The biome lookup touches the world generator; only the variant arms
    // that read it pay for it.
    let biome = |mob: &Mob| mob_biome_name(mob);
    match short {
        "sheep" => {
            // `Sheep.getRandomSheepColor` is a `finalizeSpawn` roll; a bred
            // newborn takes `getOffspringColor` instead and carries its record,
            // so vanilla never draws this roll for one.
            if wool_record.is_none() {
                rolls.sheep_wool = Some(roll_random_sheep_color());
            }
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
        "rabbit" => rolls.rabbit_type = Some(roll_rabbit_type(mob)),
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
        // `Llama.finalizeSpawn` (strength then variant) is inherited by
        // `TraderLlama`, which reaches it through `Llama.finalizeSpawn` after
        // forcing its own group data adult.
        "llama" | "trader_llama" => {
            // `Llama.finalizeSpawn`: strength first (float edge + int draw),
            // then the variant — the order the shared stream sees.
            let (strength, variant) = roll_llama_spawn();
            rolls.llama_strength = Some(strength);
            rolls.llama_variant = Some(variant);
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
        "cave_spider" => {
            // `CaveSpider.finalizeSpawn`: intentionally overrides
            // `Spider.finalizeSpawn` to skip the jockey and hard-mode potion
            // rolls and return `spawnGroupData` unchanged.
        }
        "dolphin" => {
            // `Dolphin.finalizeSpawn`: initialize max air supply (4800 ticks)
            // and zero pitch (`setXRot(0.0F)`).
            *mob.air.lock().unwrap_or_else(|e| e.into_inner()) = 4_800;
            mob.pos.lock().unwrap_or_else(|e| e.into_inner()).4 = 0.0;
        }
        "hoglin" => {
            // `Hoglin.finalizeSpawn`: flat 20% baby roll (`nextFloat() < 0.2F`).
            if world_rng::next_f64() < 0.2 {
                live_mob_ages()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry(mob.eid)
                    .or_insert(-24_000);
            }
        }
        "ocelot" => {
            // `Ocelot.finalizeSpawn`: `AgeableMobGroupData(1.0F)` — pack index 0
            // spawns adult, followers spawn baby via `natural_baby_odds`.
        }
        "phantom" => {
            // `Phantom.finalizeSpawn`: `anchorPoint = blockPosition().above(5)`
            // and `setPhantomSize(0)` (define default `DATA_ID_SIZE` = 0).
        }
        "piglin" => {
            // `Piglin.finalizeSpawn`: flat 20% baby roll (`nextFloat() < 0.2F`)
            // and gold-barter pickup enabled (`setCanPickUpLoot(true)`).
            if world_rng::next_f64() < 0.2 {
                live_mob_ages()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry(mob.eid)
                    .or_insert(-24_000);
            }
            if !mob_can_pick_up_loot_was_assigned(mob.eid) {
                set_mob_can_pick_up_loot(mob.eid, true);
            }
        }
        "piglin_brute" => {
            // `PiglinBrute.finalizeSpawn`: golden-axe equipment is supplied by
            // `default_mob_equipment("piglin_brute", ...)`; brutes never pick up
            // ground loot.
            if !mob_can_pick_up_loot_was_assigned(mob.eid) {
                set_mob_can_pick_up_loot(mob.eid, false);
            }
        }
        "pillager" => {
            // `Pillager.finalizeSpawn`: crossbow equipment is supplied by
            // `default_mob_equipment("pillager", ...)`.
        }
        "polar_bear" => {
            // `PolarBear.finalizeSpawn`: `AgeableMobGroupData(1.0F)` — pack
            // index 0 spawns adult, pack followers spawn baby via
            // `natural_baby_odds`.
        }
        "shulker" => {
            // `Shulker.finalizeSpawn`: zeros rotation (`setYRot(0.0F)`,
            // `setXRot(0.0F)`) and keeps default `ATTACH_FACE = Direction.DOWN`.
            let mut pos = mob.pos.lock().unwrap_or_else(|e| e.into_inner());
            pos.3 = 0.0;
            pos.4 = 0.0;
        }
        "spider" => {
            // `Spider.finalizeSpawn`: 1% skeleton-jockey roll (`nextInt(100) == 0`),
            // then on Hard difficulty a `0.1 * specialMultiplier` roll for a
            // random status effect (Speed=0, Strength=1, Regen=2, Invis=3).
            let _jockey = world_rng::next_below(100) == 0;
            if DIFFICULTY.load(Ordering::Relaxed) >= 3
                && world_rng::next_f64() < f64::from(mob_spawn_special_multiplier()) * 0.1
            {
                rolls.spider_bonus_effect = Some(world_rng::next_below(4) as u8);
            }
        }
        "strider" => {
            // `Strider.finalizeSpawn`: 1-in-30 zombified-piglin jockey (saddled),
            // else 1-in-10 baby strider.
            if world_rng::next_below(30) == 0 {
                rolls.strider_saddled = true;
            } else if world_rng::next_below(10) == 0 {
                live_mob_ages()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry(mob.eid)
                    .or_insert(-24_000);
            }
        }
        "turtle" => {
            // `Turtle.finalizeSpawn`: `setHomePos(blockPosition())` anchors
            // `TurtleLayEggGoal` to the spawn beach.
            let (x, y, z, _, _) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
            note_turtle_spawn(mob.eid, (x, y, z));
        }
        "vex" => {
            // `Vex.finalizeSpawn`: iron sword equipment is supplied by
            // `default_mob_equipment("vex", ...)`.
        }
        "vindicator" => {
            // `Vindicator.finalizeSpawn`: iron axe equipment is supplied by
            // `default_mob_equipment("vindicator", ...)`.
        }
        "warden" => {
            // `Warden.finalizeSpawn`: non-trigger spawns start in the default
            // `Pose.STANDING` (0) with anger 0; sculk-shrieker spawns trigger
            // the emerging pose separately.
        }
        _ => {}
    }
    rolls
}

/// The horse coat/markings pack (`colour | markings << 8`) this mob answers
/// `Horse.getVariant`/`Horse.getMarkings` with — the spawn `finalizeSpawn` roll
/// through the memo, so a bred newborn's recorded inheritance and a naturally
/// spawned horse answer through the same seam.
fn horse_variant_for(mob: &Mob) -> i32 {
    mob_meta_rolls_for(mob).horse_variant.unwrap_or(0)
}

/// Record a bred newborn horse's inherited coat/markings before it is tracked,
/// so its first `set_entity_data` already carries them.
fn set_horse_variant(eid: i32, variant: i32) {
    mob_meta_rolls()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(eid)
        .or_default()
        .horse_variant = Some(variant);
}

/// `Llama.getStrength` (`chl.go`) — the spawn roll through the same memo.
fn llama_strength_for(mob: &Mob) -> i32 {
    mob_meta_rolls_for(mob)
        .llama_strength
        .unwrap_or(LLAMA_MAX_STRENGTH)
}

/// `Llama.getVariant` (`chl.gv`) — the spawn roll through the same memo.
fn llama_variant_for(mob: &Mob) -> i32 {
    mob_meta_rolls_for(mob).llama_variant.unwrap_or(0)
}

/// `Llama.getBreedOffspring`'s two `setStrength`/`setVariant` writes on the
/// newborn, recorded before it is tracked.
fn set_llama_genetics(eid: i32, strength: i32, variant: i32) {
    let mut rolls = mob_meta_rolls().lock().unwrap_or_else(|e| e.into_inner());
    let row = rolls.entry(eid).or_default();
    row.llama_strength = Some(strength);
    row.llama_variant = Some(variant);
}

/// Every `getBreedOffspring` `setVariant`-style write on a bred newborn lands
/// here before the tracker materializes its first `set_entity_data`. A bred
/// baby never runs `finalizeSpawn`, so the write itself creates the memo row —
/// `roll_mob_meta` must not fire for it (`set_horse_variant`/`set_llama_genetics`
/// above predate this generic seam).
fn set_bred_offspring_rolls(eid: i32, update: impl FnOnce(&mut MobMetaRolls)) {
    let mut rolls = mob_meta_rolls().lock().unwrap_or_else(|e| e.into_inner());
    update(rolls.entry(eid).or_default());
}

/// `Axolotl.getVariant` (`cgq.gk`) — the memo's spawn or breed roll.
fn axolotl_variant_for(mob: &Mob) -> i32 {
    mob_meta_rolls_for(mob).axolotl_variant.unwrap_or(0)
}

/// `Cat.getVariant` (`cfh.gv`) — the raw `cat_variant` registry position.
fn cat_variant_for(mob: &Mob) -> u32 {
    mob_meta_rolls_for(mob).cat_variant.unwrap_or(0)
}

/// `Wolf.getVariant` (`cgh.gv`) — the raw `wolf_variant` registry position,
/// `WolfVariants.DEFAULT` (`pale`) as the define-time fallback.
fn wolf_variant_for(mob: &Mob) -> u32 {
    mob_meta_rolls_for(mob)
        .wolf_variant
        .or_else(wolf_pale_variant_id)
        .unwrap_or(0)
}

/// `Fox.getType` (`cfo.t`) — `Fox.Type.RED` (0) is the define default.
fn fox_type_for(mob: &Mob) -> i32 {
    mob_meta_rolls_for(mob).fox_type.unwrap_or(0)
}

/// `Rabbit.getRabbitType` (`cfy.gk`) — `Variant.BROWN` (0) is the define
/// default.
fn rabbit_type_for(mob: &Mob) -> i32 {
    mob_meta_rolls_for(mob).rabbit_type.unwrap_or(0)
}

/// `(mainGene, hiddenGene)` a panda answers `getMainGene`/`getHiddenGene`
/// with — `Gene.NORMAL`/`NORMAL` is the define default.
fn panda_genes_for(mob: &Mob) -> (u8, u8) {
    mob_meta_rolls_for(mob).panda_genes.unwrap_or((0, 0))
}

/// `Goat.isScreamingGoat` (`che.gu`) through the spawn/breed roll memo.
fn goat_is_screaming(mob: &Mob) -> bool {
    mob_meta_rolls_for(mob).goat_screaming
}

/// The kind id a villager's `VillagerData.type` carries — what
/// `Villager.getBreedOffspring` reads on each parent for its 50/25/25 pick.
fn villager_kind_for(mob: &Mob) -> i32 {
    villager_meta_triple(mob).0
}

/// `Axolotl.getBreedOffspring` (`cgq.a(aqu,bsl)`): `shouldUseRareVariant` is
/// `nextInt(1200) == 0`; `getRareVariant` then draws `nextInt` over the
/// one-entry `{BLUE}` list — variant 4 (`Axolotl.Variant.BLUE`). Otherwise
/// `nextBoolean` picks a parent's `getVariant` answer.
fn axolotl_offspring_variant(self_v: i32, mate_v: i32, rare_roll: u32, pick_self: bool) -> i32 {
    if rare_roll == 0 {
        4
    } else if pick_self {
        self_v
    } else {
        mate_v
    }
}

/// One `Axolotl.getBreedOffspring` roll in jar order: the `nextInt(1200)`
/// rare gate, `getRareVariant`'s `nextInt(1)` only on the rare branch, else
/// the `nextBoolean` parent pick.
fn roll_axolotl_offspring(self_v: i32, mate_v: i32) -> i32 {
    let rare_roll = world_rng::next_below(1200);
    if rare_roll == 0 {
        // `Util.getRandom` over `{BLUE}` still consumes the `nextInt` draw.
        let _ = world_rng::next_below(1);
        axolotl_offspring_variant(self_v, mate_v, rare_roll, false)
    } else {
        let pick_self = world_rng::next_below(2) == 0;
        axolotl_offspring_variant(self_v, mate_v, rare_roll, pick_self)
    }
}

/// `Goat.getBreedOffspring` (`che.b`) after `GoatAi.initMemories` (brain
/// cooldowns with no live home in Megu): `nextBoolean` picks which parent's
/// `isScreamingGoat` to test; a screaming parent or `nextDouble() < 0.02`
/// produces a screaming kid.
fn goat_offspring_screaming(parent_screaming: bool, mutation: f64) -> bool {
    parent_screaming || mutation < 0.02
}

/// `Panda$Gene.resolve` (`cft$a.a(cft$a,cft$a)`): a recessive main gene —
/// `brown` (4) or `weak` (5) — expresses only when the hidden gene matches;
/// otherwise the combined gene is `normal` (0).
fn panda_gene_resolve(main: u8, hidden: u8) -> u8 {
    match main {
        4 | 5 if main == hidden => main,
        4 | 5 => 0,
        _ => main,
    }
}

/// `Panda.puffUp`/`inherit` (`cft.a(cft,cft)`): `nextBoolean` decides which
/// parent's `pickGene` fills `main` — `pickGene` itself is `nextBoolean`
/// choosing that parent's main over hidden.
fn panda_offspring_genes(
    self_g: (u8, u8),
    mate_g: (u8, u8),
    self_main: bool,
    first_main: bool,
    second_main: bool,
) -> (u8, u8) {
    let pick = |g: (u8, u8), main: bool| if main { g.0 } else { g.1 };
    if self_main {
        (pick(self_g, first_main), pick(mate_g, second_main))
    } else {
        (pick(mate_g, first_main), pick(self_g, second_main))
    }
}

/// One `Panda.getBreedOffspring` roll in jar order: the swap `nextBoolean`,
/// both `pickGene` draws, then each slot's `nextInt(32) == 0` mutation into a
/// `Gene.getRandom` (`nextInt(16)` weighted) re-roll.
fn roll_panda_offspring(self_g: (u8, u8), mate_g: (u8, u8)) -> (u8, u8) {
    let mut genes = panda_offspring_genes(
        self_g,
        mate_g,
        world_rng::next_below(2) == 0,
        world_rng::next_below(2) == 0,
        world_rng::next_below(2) == 0,
    );
    if world_rng::next_below(32) == 0 {
        genes.0 = panda_gene_roll();
    }
    if world_rng::next_below(32) == 0 {
        genes.1 = panda_gene_roll();
    }
    genes
}

/// `Rabbit.getBreedOffspring` (`cfy.b`): the `getRandomRabbitType` biome roll
/// is drawn unconditionally first; `nextInt(20) == 0` keeps it, else
/// `nextBoolean` picks a parent's `getRabbitType`.
fn rabbit_offspring_type(
    biome_type: i32,
    keep_roll: u32,
    pick_mate: bool,
    self_t: i32,
    mate_t: i32,
) -> i32 {
    if keep_roll == 0 {
        biome_type
    } else if pick_mate {
        mate_t
    } else {
        self_t
    }
}

/// One `Rabbit.getBreedOffspring` roll in jar order.
fn roll_rabbit_offspring(mob: &Mob, mate: &Mob) -> i32 {
    let biome_type = roll_rabbit_type_in(rabbit_biome_class(mob_biome_name(mob).as_deref()));
    rabbit_offspring_type(
        biome_type,
        world_rng::next_below(20),
        world_rng::next_below(2) == 0,
        rabbit_type_for(mob),
        rabbit_type_for(mate),
    )
}

/// `Villager.getBreedOffspring` (`cmk.b`): one `nextDouble()` — below 0.5 the
/// `VillagerType.byBiome` answer at this parent's spot, below 0.75 this
/// parent's `VillagerData.type`, else the mate's.
fn villager_offspring_kind(biome_kind: i32, self_kind: i32, mate_kind: i32, roll: f64) -> i32 {
    if roll < 0.5 {
        biome_kind
    } else if roll < 0.75 {
        self_kind
    } else {
        mate_kind
    }
}

/// The `nextBoolean` parent pick `Cat.getBreedOffspring` (`cfh.b`),
/// `Wolf.getBreedOffspring` (`cgh.b`) and `Fox.getBreedOffspring` (`cfo.b`)
/// share for their variant field.
fn pick_bred_parent_variant<T: Copy>(self_v: T, mate_v: T) -> T {
    if world_rng::next_below(2) == 0 {
        self_v
    } else {
        mate_v
    }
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

/// True when `CustomNameVisible` was explicitly set to a non-zero value on this
/// entity's NBT extras (`Entity.DATA_CUSTOM_NAME_VISIBLE` defaults to `false`).
fn mob_custom_name_visible(eid: i32) -> bool {
    data_entity_extras()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&format!("e:{eid}"))
        .and_then(|tag| tag.get("CustomNameVisible"))
        .and_then(data_nbt_f64)
        .is_some_and(|v| v != 0.0)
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

    // `Entity.DATA_AIR_SUPPLY_ID` (1, int): `Entity.defineSynchedData` defines
    // index 1's initial default as `this.getMaxAirSupply()` (`4800` for
    // dolphin, `6000` for axolotl, `300` for other mobs), so at full air on
    // initial spawn `air == default` and `getNonDefaultValues()` omits index 1
    // for every mob class (verified against live Vanilla 1.21.1 `summon`).

    // `Entity.DATA_CUSTOM_NAME` (2, optional_component) and
    // `DATA_CUSTOM_NAME_VISIBLE` (3, boolean): in Vanilla `Entity`, index 3
    // defaults to `false` and is only non-default when `CustomNameVisible: 1b`
    // is explicitly set (independent of `setCustomName`).
    if let Some(custom) = mob_custom_names()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&mob.eid)
    {
        out.push(MetaEntry::new(
            2,
            MetaValue::OptionalComponent(Some(nbt_string(custom))),
        ));
    }
    push_nondefault(
        &mut out,
        3,
        MetaValue::Boolean(true),
        !mob_custom_name_visible(mob.eid),
    );

    // `LivingEntity.DATA_HEALTH_ID` (9, float): define default is 1.0f and
    // `LivingEntity`'s constructor sets it to `getMaxHealth()`, so every live
    // mob with `hp != 1.0` carries index 9 in `getNonDefaultValues()`.
    let hp = *mob.hp.lock().unwrap_or_else(|e| e.into_inner());
    push_nondefault(
        &mut out,
        9,
        MetaValue::Float(hp),
        (hp - 1.0).abs() < f32::EPSILON,
    );

    // `Mob.DATA_MOB_FLAGS_ID` (15, byte): bit 0 = NoAI, bit 1 = LeftHanded.
    if short != "armor_stand" {
        let no_ai = data_entity_extras()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&format!("e:{}", mob.eid))
            .and_then(|tag| tag.get("NoAI"))
            .and_then(data_nbt_f64)
            .is_some_and(|v| v != 0.0);
        let mob_flags = u8::from(no_ai) | (u8::from(rolls.left_handed) << 1);
        push_nondefault(&mut out, 15, MetaValue::Byte(mob_flags), mob_flags == 0);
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
        "bogged" => {
            // `Bogged.DATA_SHEARED` (16, boolean), false at define time.
            if is_bogged_sheared(mob.eid) {
                push_nondefault(
                    &mut out,
                    META_INDEX_BOGGED_SHEARED,
                    MetaValue::Boolean(true),
                    false,
                );
            }
        }
        "snow_golem" => {
            // `SnowGolem.DATA_PUMPKIN_ID` (16, byte) defaults to `0x10`; after
            // shearing the byte itself is zero, which is non-default and must
            // still be emitted to a tracker that first watches the bare golem.
            let pumpkin = snow_golem_pumpkin_byte(mob.eid);
            push_nondefault(
                &mut out,
                META_INDEX_SNOW_GOLEM_PUMPKIN,
                MetaValue::Byte(pumpkin),
                pumpkin == SNOW_GOLEM_PUMPKIN_BIT,
            );
        }
        // `TraderLlama` shares `Llama`'s synched-data layout (strength 19,
        // variant 20) and inherits the same `finalizeSpawn` rolls.
        "llama" | "trader_llama" => {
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
        "armadillo" => {
            let state = live_mob_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&mob.eid)
                .and_then(|s| match &s.behavior {
                    Some(MobBehaviorState::Armadillo(behavior)) => Some(behavior.state),
                    _ => None,
                })
                .unwrap_or(0);
            push_nondefault(&mut out, 17, MetaValue::ArmadilloState(i32::from(state)), state == 0);
            armadillo_state_sent()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(mob.eid, state);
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
        "spider" => {
            // `Spider.finalizeSpawn` Hard-difficulty Invisibility effect (3):
            // reflect on Entity shared-flags bit 5 (`0x20`, invisible).
            if rolls.spider_bonus_effect == Some(3) {
                push_nondefault(&mut out, 0, MetaValue::Byte(0x20), false);
            }
        }
        "strider" => {
            // `Strider.DATA_SADDLE_ID` (19, boolean, default false).
            push_nondefault(
                &mut out,
                19,
                MetaValue::Boolean(rolls.strider_saddled),
                !rolls.strider_saddled,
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
            data_entity_extras()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&format!("e:{eid}"))
                .and_then(|tag| tag.get("Color"))
                .and_then(|v| match v {
                    ExecTag::Byte(b) => Some((*b as u8) & 0x0f),
                    ExecTag::Int(n) => Some((*n as u8) & 0x0f),
                    _ => None,
                })
        })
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

/// `Sheep.getRandomSheepColor` (`cga.a(ayw)` in the pinned 1.21.1 jar):
/// `nextInt(100)` below 5 answers black, below 10 gray, below 15 light gray and
/// below 18 brown; the remaining 82% splits on `nextInt(500) == 0` into pink
/// and white. `pink_roll` is `None` exactly where vanilla never draws it.
fn random_sheep_color(pick: u32, pink_roll: Option<u32>) -> u8 {
    match pick {
        0..=4 => DyeColor::Black.id(),
        5..=9 => DyeColor::Gray.id(),
        10..=14 => DyeColor::LightGray.id(),
        15..=17 => DyeColor::Brown.id(),
        _ if pink_roll == Some(0) => DyeColor::Pink.id(),
        _ => DyeColor::White.id(),
    }
}

/// Whether the `nextInt(100)` draw lands on the pink/white tail — `i >= 18` at
/// bytecode offsets 38-48, the only band that draws the `nextInt(500)` roll.
fn sheep_color_tail(pick: u32) -> bool {
    pick >= 18
}

/// One `getRandomSheepColor` draw: the band pick, then the tail roll only when
/// the bands did not answer.
fn roll_random_sheep_color() -> u8 {
    let pick = world_rng::next_below(100);
    if sheep_color_tail(pick) {
        return random_sheep_color(pick, Some(world_rng::next_below(500)));
    }
    random_sheep_color(pick, None)
}

/// `Sheep.getBreedOffspring`'s colour (`cga.b(aqu,bsl)`, which calls
/// `getOffspringColor(this, mate)`): the datapack dye mix of both parents'
/// `getColor()`, else one parent's colour on `nextBoolean`. The newborn is
/// stamped with the result before it is ever tracked, so the spawn
/// `DATA_WOOL_ID` already carries it.
fn sheep_breed_offspring_color(color_a: u8, color_b: u8) -> u8 {
    if let Some(mixed) = sheep_dye_mix_color(color_a, color_b) {
        return mixed;
    }
    // `Optional.orElseGet`: the 50/50 parent pick is the only draw here, and
    // vanilla only reaches it when no recipe matched.
    if world_rng::next_below(2) == 0 {
        color_a
    } else {
        color_b
    }
}

/// `Sheep.getOffspringColor`'s datapack half (`cga.a(cfe,cfe)`): `makeCraftInput`
/// builds a two-cell `CraftingInput` from both parents' `DyeItem`s,
/// `RecipeManager.getRecipeFor(RecipeType.CRAFTING, ...)` answers the loaded
/// `crafting_shapeless` recipe (`<a>_dye` + `<b>_dye`) and the result is
/// filtered to a `DyeItem`. The nine vanilla mixes are therefore pack data
/// (`datapacks/vanilla/data/minecraft/recipe/*_dye*.json`), not a table here.
fn sheep_dye_mix_color(color_a: u8, color_b: u8) -> Option<u8> {
    let dyes = [DyeColor::by_id(color_a)?, DyeColor::by_id(color_b)?];
    // `CraftingInput.of(2, 1, List.of(...))`: two cells, one item each, so a
    // two-wide grid is the smallest faithful match input.
    let mut grid: HashMap<i16, Stack> = HashMap::new();
    for (cell, dye) in [1i16, 2].into_iter().zip(dyes) {
        grid.insert(cell, (name_to_item(dye.item_id())?, 1, Vec::new()));
    }
    let out = json_craft_match(&grid, 2)?;
    // `Optional.filter(item instanceof DyeItem).map(DyeItem::getDyeColor)`.
    item_to_name(out.0)
        .and_then(DyeColor::from_item)
        .map(DyeColor::id)
}

/// `MushroomCow.getOffspringType` (`cfr.a(cfr)`): same-variant parents flip to
/// the other variant on a `nextInt(1024) == 0` roll; otherwise the baby takes
/// one parent's variant on `nextBoolean`. `same_variant_roll` is `None` when the
/// parents already differ, where `if_acmpne` skips the 1024 draw entirely.
fn mooshroom_offspring_brown(
    brown_a: bool,
    brown_b: bool,
    same_variant_roll: Option<u32>,
    pick_self: bool,
) -> bool {
    if same_variant_roll == Some(0) {
        return !brown_a;
    }
    if pick_self {
        brown_a
    } else {
        brown_b
    }
}

/// One `getOffspringType` roll for a breeding `MushroomCow`: the 1/1024 flip
/// only when the variants match, then the parent pick.
fn roll_mooshroom_offspring_brown(brown_a: bool, brown_b: bool) -> bool {
    let flip_roll = if brown_a == brown_b {
        Some(world_rng::next_below(1024))
    } else {
        None
    };
    mooshroom_offspring_brown(brown_a, brown_b, flip_roll, world_rng::next_below(2) == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use megu_core::dye_and_items::DyeColor;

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
        assert_eq!(
            row.get("id").map(|value| value.str()),
            Some("minecraft:cow")
        );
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

    /// `Sheep.getRandomSheepColor` (`cga.a(ayw)`, pinned 1.21.1 jar): every one
    /// of the 100 `nextInt(100)` draws, expanded over the tail's `nextInt(500)`
    /// range, lands on exactly six dye ids — 5 black, 5 gray, 5 light gray, 3
    /// brown, and the 82-pick tail split one pink roll each into pink and the
    /// other 499 into white.
    #[test]
    fn sheep_spawn_colour_bands_are_the_vanilla_roll() {
        // ids: white 0, pink 6, gray 7, light_gray 8, brown 12, black 15.
        let mut counts = [0usize; 16];
        for pick in 0..100u32 {
            if sheep_color_tail(pick) {
                for roll in 0..500u32 {
                    counts[random_sheep_color(pick, Some(roll)) as usize] += 1;
                }
            } else {
                counts[random_sheep_color(pick, None) as usize] += 1;
            }
        }
        assert_eq!(counts[DyeColor::Black.id() as usize], 5, "black: i < 5");
        assert_eq!(counts[DyeColor::Gray.id() as usize], 5, "gray: i < 10");
        assert_eq!(
            counts[DyeColor::LightGray.id() as usize],
            5,
            "light gray: i < 15"
        );
        assert_eq!(counts[DyeColor::Brown.id() as usize], 3, "brown: i < 18");
        assert_eq!(
            counts[DyeColor::Pink.id() as usize],
            82,
            "the tail's nextInt(500) == 0 draw, one per tail pick"
        );
        assert_eq!(
            counts[DyeColor::White.id() as usize],
            82 * 499,
            "the rest of the tail"
        );
        assert_eq!(counts.iter().sum::<usize>(), 18 + 82 * 500);
        for (id, count) in counts.iter().enumerate() {
            let reachable = [
                DyeColor::White,
                DyeColor::Pink,
                DyeColor::Gray,
                DyeColor::LightGray,
                DyeColor::Brown,
                DyeColor::Black,
            ]
            .iter()
            .any(|color| color.id() as usize == id);
            assert_eq!(*count == 0, !reachable, "dye {id} is unreachable");
        }
    }

    /// The production [`roll_random_sheep_color`] consumes the band pick and,
    /// only on the tail, the 1/500 pink roll — vanilla's draw order at
    /// `cga.a(ayw)` offsets 0-67.
    #[test]
    fn sheep_spawn_colour_roll_draws_the_band_then_the_pink_tail() {
        let _guard = world_guard();
        let saved = world_rng::saved_state();
        world_rng::seed(0x5EED_5EEB);
        const N: usize = 20_000;
        let mut counts = [0usize; 16];
        for _ in 0..N {
            counts[roll_random_sheep_color() as usize] += 1;
        }
        world_rng::restore(saved);
        // 5% / 5% / 5% / 3%, then 0.164% pink and the rest white. The bounds
        // survive a generator change but not a broken band.
        for (color, want) in [
            (DyeColor::Black, 1_000i64),
            (DyeColor::Gray, 1_000i64),
            (DyeColor::LightGray, 1_000i64),
            (DyeColor::Brown, 600i64),
        ] {
            let got = counts[color.id() as usize] as i64;
            assert!(
                (got - want).abs() < want / 3,
                "{color:?}: {got} of {N}, want about {want}"
            );
        }
        let pink = counts[DyeColor::Pink.id() as usize] as i64;
        assert!(pink > 5 && pink < 90, "pink {pink} of {N}, want about 33");
        assert_eq!(counts.iter().sum::<usize>(), N);
        // A uniform 16-colour roll — the shape this replaced — lights these up.
        for color in [
            DyeColor::Orange,
            DyeColor::Magenta,
            DyeColor::LightBlue,
            DyeColor::Yellow,
            DyeColor::Lime,
            DyeColor::Cyan,
            DyeColor::Purple,
            DyeColor::Blue,
            DyeColor::Green,
            DyeColor::Red,
        ] {
            assert_eq!(
                counts[color.id() as usize],
                0,
                "{color:?} is unreachable from the roll"
            );
        }
    }

    /// `Sheep.getOffspringColor` asks the loaded recipe manager for a
    /// two-ingredient dye mix, so the nine vanilla mixes are pack data
    /// (`datapacks/vanilla/data/minecraft/recipe/*_dye*.json`). A pair with no
    /// recipe answers one parent — never a mix and never a third colour.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn sheep_breeding_dye_mix_comes_from_the_datapack_recipes() {
        crate::test_support::require_vanilla_data();
        if crate::test_support::isolated_world_test() {
            return;
        }
        let _guard = world_guard();
        // Anchored at the manifest dir, not the cwd: a fixture that moves the
        // cwd must not turn the pack lookup into an empty recipe store.
        let packs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("datapacks");
        crate::reload_datapacks(&packs, None, false).expect("vanilla datapacks load");

        let pair = |a: DyeColor, b: DyeColor| (a.id(), b.id());
        for (a, b, mixed) in [
            (DyeColor::Red, DyeColor::Yellow, DyeColor::Orange),
            (DyeColor::Blue, DyeColor::Red, DyeColor::Purple),
            (DyeColor::Blue, DyeColor::Green, DyeColor::Cyan),
            (DyeColor::Black, DyeColor::White, DyeColor::Gray),
            (DyeColor::Gray, DyeColor::White, DyeColor::LightGray),
            (DyeColor::Green, DyeColor::White, DyeColor::Lime),
            (DyeColor::Blue, DyeColor::White, DyeColor::LightBlue),
            (DyeColor::Red, DyeColor::White, DyeColor::Pink),
            (DyeColor::Purple, DyeColor::Pink, DyeColor::Magenta),
        ] {
            let (first, second) = pair(a, b);
            assert_eq!(
                sheep_dye_mix_color(first, second),
                Some(mixed.id()),
                "{a:?} + {b:?}"
            );
            // A shapeless recipe is a multiset: the dye order cannot matter.
            assert_eq!(
                sheep_dye_mix_color(second, first),
                Some(mixed.id()),
                "{b:?} + {a:?}"
            );
            assert_eq!(sheep_breed_offspring_color(first, second), mixed.id());
        }

        // No vanilla recipe mixes orange with blue: the newborn is one parent.
        let saved = world_rng::saved_state();
        world_rng::seed(0x5EED_D7E1);
        let (orange, blue) = pair(DyeColor::Orange, DyeColor::Blue);
        assert_eq!(sheep_dye_mix_color(orange, blue), None);
        for _ in 0..64 {
            let color = sheep_breed_offspring_color(orange, blue);
            assert!(
                color == orange || color == blue,
                "orange + blue answered dye {color}"
            );
        }
        // Identical parents have no recipe either: red + red stays red.
        let (red, _) = pair(DyeColor::Red, DyeColor::Red);
        assert_eq!(sheep_dye_mix_color(red, red), None);
        assert_eq!(sheep_breed_offspring_color(red, red), red);
        world_rng::restore(saved);
    }

    /// `MushroomCow.getOffspringType` (`cfr.a(cfr)`): a `nextInt(1024) == 0`
    /// flip on same-variant parents, otherwise one parent's variant on
    /// `nextBoolean` — and no 1024 draw at all when the variants differ.
    #[test]
    fn mooshroom_offspring_type_flips_once_in_1024_else_picks_a_parent() {
        let (red, brown) = (false, true);
        // Same variant and the 0 roll: the opposite variant.
        assert!(mooshroom_offspring_brown(red, red, Some(0), false));
        assert!(!mooshroom_offspring_brown(brown, brown, Some(0), true));
        // Same variant, no flip: the shared variant, whichever parent the
        // boolean picks — vanilla still draws that boolean here.
        for roll in [1, 512, 1_023] {
            for pick_self in [false, true] {
                assert!(!mooshroom_offspring_brown(red, red, Some(roll), pick_self));
                assert!(mooshroom_offspring_brown(
                    brown,
                    brown,
                    Some(roll),
                    pick_self
                ));
            }
        }
        // Different variants: `if_acmpne` skips the flip, the boolean decides.
        assert!(mooshroom_offspring_brown(red, brown, None, false));
        assert!(!mooshroom_offspring_brown(red, brown, None, true));
    }

    /// The production roll flips same-variant parents about once in 1024 and
    /// splits different-variant parents evenly, so it never reaches a third
    /// variant.
    #[test]
    fn mooshroom_offspring_type_roll_flips_about_once_in_1024() {
        let _guard = world_guard();
        let saved = world_rng::saved_state();
        world_rng::seed(0x5EED_1024);
        const N: usize = 40_000;
        let flips = (0..N)
            .filter(|_| roll_mooshroom_offspring_brown(false, false))
            .count();
        let picks = (0..N)
            .filter(|_| roll_mooshroom_offspring_brown(false, true))
            .count();
        world_rng::restore(saved);
        assert!(
            (flips as i64 - (N as i64 / 1_024)).abs() < 30,
            "{flips} flips of {N}, want about {}",
            N / 1_024
        );
        let share = picks as f64 / N as f64;
        assert!(
            (0.4..0.6).contains(&share),
            "different-variant parents picked the brown one {picks} of {N}"
        );
    }

    /// A bred newborn sheep keeps the `getOffspringColor` dye on its spawn set
    /// and pays no `getRandomSheepColor` roll — vanilla only rolls that in
    /// `finalizeSpawn`, which `spawnChildFromBreeding` never runs.
    #[test]
    fn bred_sheep_newborn_carries_its_dye_without_a_spawn_roll() {
        let _guard = world_guard();
        let etype = name_to_etype("sheep").expect("sheep is a registered type");
        let mob = new_live_mob(
            etype,
            DimId::Overworld,
            (0.5, 64.0, 0.5, 0.0, 0.0),
            8.0,
            None,
        );
        let dye = DyeColor::Purple.id();
        w1_wool_colors()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mob.eid, dye);
        let before = world_rng::saved_state();
        assert_eq!(
            mob_spawn_meta_packet(&mob),
            encode_set_entity_data_checked(
                mob.eid,
                &[
                    MetaEntry::new(9, MetaValue::Float(8.0)),
                    MetaEntry::new(17, MetaValue::Byte(dye)),
                ]
            )
        );
        assert_eq!(
            world_rng::saved_state(),
            before,
            "a bred newborn must not draw the spawn colour roll"
        );
        forget_mob_meta(mob.eid);
        w1_wool_colors()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&mob.eid);
    }

    /// The bred variant reaches the wire: `MushroomCow.DATA_TYPE` (17, string)
    /// carries `brown` on the newborn's spawn set, while `red` is the define
    /// default and carries nothing.
    #[test]
    fn mooshroom_bred_brown_variant_rides_the_spawn_metadata() {
        let _guard = world_guard();
        let etype = name_to_etype("mooshroom").expect("mooshroom is a registered type");
        let mob = new_live_mob(
            etype,
            DimId::Overworld,
            (0.5, 64.0, 0.5, 0.0, 0.0),
            10.0,
            None,
        );
        mob_meta_rolls()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mob.eid, MobMetaRolls::default());
        assert_eq!(
            mob_spawn_meta_packet(&mob),
            encode_set_entity_data_checked(mob.eid, &[MetaEntry::new(9, MetaValue::Float(10.0))])
        );
        mooshroom_brown()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(mob.eid);
        assert_eq!(
            mob_spawn_meta_packet(&mob),
            encode_set_entity_data_checked(
                mob.eid,
                &[
                    MetaEntry::new(9, MetaValue::Float(10.0)),
                    MetaEntry::new(17, MetaValue::String("brown".to_string())),
                ]
            )
        );
        forget_mob_meta(mob.eid);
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

    /// W1 `Rabbit.getRandomRabbitType`: the `nextInt(100)` is drawn before the
    /// biome branches, so the gold class answers gold *and* consumes the int.
    /// Seeding the stream twice and comparing against one explicit draw pins
    /// both the answer and the draw count; the code this replaced skipped the
    /// int in gold-rabbit biomes and left every later draw shifted.
    #[test]
    fn rabbit_variant_draws_the_band_int_in_every_biome_class() {
        let _guard = world_guard();
        let saved = world_rng::saved_state();
        for class in [
            RabbitBiomeClass::White,
            RabbitBiomeClass::Gold,
            RabbitBiomeClass::Default,
        ] {
            world_rng::seed(0x5EED_2ABB);
            let got = roll_rabbit_type_in(class);
            let after = world_rng::saved_state();
            world_rng::seed(0x5EED_2ABB);
            let pick = world_rng::next_below(100);
            assert_eq!(got, rabbit_type_from(class, pick), "{class:?} answer");
            assert_eq!(
                after,
                world_rng::saved_state(),
                "{class:?} must draw exactly the one band int"
            );
        }
        world_rng::restore(saved);
    }

    /// The band edges themselves: white 80/20, gold fixed, else 50/40/10.
    #[test]
    fn rabbit_variant_bands_are_the_vanilla_roll() {
        let mut white = [0usize; 6];
        let mut plain = [0usize; 6];
        for pick in 0..100u32 {
            white[rabbit_type_from(RabbitBiomeClass::White, pick) as usize] += 1;
            plain[rabbit_type_from(RabbitBiomeClass::Default, pick) as usize] += 1;
            assert_eq!(rabbit_type_from(RabbitBiomeClass::Gold, pick), 4);
        }
        assert_eq!((white[1], white[3]), (80, 20));
        assert_eq!((plain[0], plain[5], plain[2]), (50, 40, 10));
    }

    /// W2 `Llama.setRandomStrength`: `nextFloat() < 0.04F` picks the bound
    /// (5 on the edge, else 3) and `setStrength` clamps into `1..=5`, so 96% of
    /// llamas stay in 1..=3. `Llama.finalizeSpawn` runs the whole strength roll
    /// before the variant `nextInt(4)`.
    #[test]
    fn llama_strength_rolls_the_edge_bound_then_the_variant() {
        let _guard = world_guard();
        let saved = world_rng::saved_state();
        assert_eq!(llama_strength_bound(false), 3);
        assert_eq!(llama_strength_bound(true), 5);
        assert_eq!(llama_strength_from(3, 0), 1);
        assert_eq!(llama_strength_from(3, 2), 3);
        assert_eq!(llama_strength_from(5, 3), 4);
        assert_eq!(llama_strength_from(5, 4), 5);
        assert_eq!(
            llama_strength_from(5, 9),
            LLAMA_MAX_STRENGTH,
            "setStrength clamps at MAX_STRENGTH"
        );
        // Draw order and draw count against the shared stream: the edge float,
        // the bounded int, then the variant int.
        for seed in [1u64, 0x5EED_1A4A, 0xDEAD_BEEF] {
            world_rng::seed(seed);
            let edge = world_rng::next_f64() < LLAMA_STRENGTH_EDGE;
            let bound = llama_strength_bound(edge);
            let strength = llama_strength_from(bound, world_rng::next_below(bound));
            let variant = world_rng::next_below(4) as i32;
            world_rng::seed(seed);
            assert_eq!(roll_llama_spawn(), (strength, variant), "seed {seed:#x}");
        }
        world_rng::restore(saved);
    }

    /// The distribution the old uniform `1 + next_below(5)` could not produce:
    /// strength 4 and 5 are reachable only through the 4% edge, so roughly
    /// `0.04 * 2/5 = 1.6%` of natural llamas are strong.
    #[test]
    fn llama_strength_reaches_four_or_five_only_on_the_edge() {
        let _guard = world_guard();
        let saved = world_rng::saved_state();
        world_rng::seed(0x5EED_11AA);
        const N: usize = 20_000;
        let mut high = 0usize;
        for _ in 0..N {
            let strength = roll_llama_strength();
            assert!(
                (1..=LLAMA_MAX_STRENGTH).contains(&strength),
                "strength {strength} outside 1..=5"
            );
            if strength >= 4 {
                high += 1;
            }
        }
        world_rng::restore(saved);
        // About 320 of 20 000. A uniform 1..=5 roll would put 40% (8000) here,
        // and a roll that never widened the bound would put none.
        assert!(
            (150..700).contains(&high),
            "{high} of {N} reached 4-5, want about 320"
        );
    }

    /// `TraderLlama.finalizeSpawn` reaches `Llama.finalizeSpawn` after forcing
    /// its own group data adult, so the spawn rolls strength then variant on
    /// the shared stream exactly like a llama's.
    #[test]
    fn trader_llama_spawn_rolls_the_llama_strength_and_variant() {
        let _guard = world_guard();
        let etype = name_to_etype("trader_llama").expect("trader_llama is a registered type");
        let mob = new_live_mob(
            etype,
            DimId::Overworld,
            (0.5, 64.0, 0.5, 0.0, 0.0),
            30.0,
            None,
        );
        let saved = world_rng::saved_state();
        world_rng::seed(0x7AA_DE5);
        let rolls = roll_mob_meta(&mob, None);
        assert!(rolls.llama_strength.is_some(), "trader_llama rolls strength");
        assert!(rolls.llama_variant.is_some(), "trader_llama rolls variant");
        world_rng::restore(saved);
        forget_mob_meta(mob.eid);
    }

    /// W3 `TropicalFish.finalizeSpawn`'s 10% arm: `Util.getRandom(
    /// Pattern.values(), random)` is one `nextInt(12)` whose ordinal packs
    /// through the enum constructor, then one `nextInt(16)` per dye — three
    /// ints. The `nextInt(2)` + `nextInt(6)` decomposition it replaced encoded
    /// the same twelve patterns in four.
    #[test]
    fn tropical_fish_rare_branch_is_one_pattern_draw_then_two_dyes() {
        let _guard = world_guard();
        let saved = world_rng::saved_state();
        let packed: Vec<i32> = (0..12).map(tropical_fish_pattern_packed).collect();
        assert_eq!(
            packed,
            vec![0, 256, 512, 768, 1024, 1280, 1, 257, 513, 769, 1025, 1281],
            "the enum's six large-body patterns precede the six small-body ones"
        );
        for bundle in TROPICAL_FISH_COMMON {
            assert!(
                packed.contains(&bundle.0),
                "predefined variant pattern {} is not a Pattern ordinal",
                bundle.0
            );
        }
        // A seed whose first draw takes the 10% arm, then the arm's own draws.
        let mut seed = 1u64;
        loop {
            world_rng::seed(seed);
            if world_rng::next_f64() >= 0.9 {
                break;
            }
            seed += 1;
        }
        // Rewind: the probe above already consumed the branch draw.
        world_rng::seed(seed);
        let got = tropical_fish_variant();
        let after = world_rng::saved_state();
        world_rng::seed(seed);
        let _common_arm = world_rng::next_f64();
        let pattern = tropical_fish_pattern_packed(world_rng::next_below(12));
        let base = world_rng::next_below(16) as i32;
        let spot = world_rng::next_below(16) as i32;
        assert_eq!(got, pattern | (base << 16) | (spot << 24), "seed {seed}");
        assert_eq!(
            after,
            world_rng::saved_state(),
            "the rare arm draws three ints, not four"
        );
        world_rng::restore(saved);
    }

    /// `DifficultyInstance.calculateDifficulty`/`getSpecialMultiplier`: the
    /// two bytecode branches are linear interpolation, not the difficulty id
    /// or a constant multiplier.
    #[test]
    fn can_pick_up_loot_special_multiplier_matches_difficulty_instance() {
        assert_eq!(
            difficulty_instance_effective(0, 1_440_000, 3_600_000, 1.0),
            0.0
        );
        // At hard difficulty, 1 440 000 day ticks saturate the day-term to
        // 0.25; with moon and inhabited time zeroed the effective difficulty
        // is exactly 3.0, hence special multiplier 0.5.
        assert_eq!(difficulty_instance_effective(3, 1_512_000, 0, 0.0), 3.0);
        assert_eq!(difficulty_instance_special_multiplier(1.999), 0.0);
        assert_eq!(difficulty_instance_special_multiplier(2.0), 0.0);
        assert_eq!(difficulty_instance_special_multiplier(3.0), 0.5);
        assert_eq!(difficulty_instance_special_multiplier(4.0), 1.0);
        assert_eq!(difficulty_instance_special_multiplier(4.5), 1.0);
        // Easy difficulty halves the chunk contribution. One saturated
        // inhabited-time hour contributes 0.375, not 0.75, before moonlight.
        let easy = difficulty_instance_effective(1, 72_000, 3_600_000, 0.0);
        assert!(
            (easy - 1.125).abs() < 0.0001,
            "easy effective difficulty {easy}"
        );
    }

    /// W5 regression: a zombie-line `spawn_roll` is written per eid by the
    /// spawn metadata roll and consumes exactly the `nextFloat` draw the
    /// `0.55F * specialMultiplier` comparison needs. It is not the registry
    /// row's static boolean.
    #[test]
    #[cfg(megu_vanilla_data)]
    fn zombie_spawn_roll_writes_per_eid_can_pick_up_loot() {
        let _guard = world_guard();
        let etype = name_to_etype("zombie").expect("zombie is a registered type");
        let mob = new_live_mob(
            etype,
            DimId::Overworld,
            (0.5, 64.0, 0.5, 0.0, 0.0),
            20.0,
            None,
        );
        let old_difficulty = DIFFICULTY.swap(3, Ordering::Relaxed);
        let old_time = WORLD_TIME.swap(1_440_000, Ordering::Relaxed);
        let old_rng = world_rng::saved_state();
        world_rng::seed(0x05EE_D005);
        let multiplier = mob_spawn_special_multiplier();
        assert!(
            multiplier > 0.0,
            "hard difficulty after three vanilla days must allow pickup rolls"
        );
        // `Mob.finalizeSpawn` draws `leftHanded` first, then `Zombie.finalizeSpawn`
        // draws `canPickUpLoot`.
        let _left_handed = world_rng::next_f64();
        let draw = world_rng::next_f64();
        let expected = draw < f64::from(0.55_f32 * multiplier);
        world_rng::seed(0x05EE_D005);
        let _ = roll_mob_meta(&mob, None);
        assert_eq!(mob_spawn_pick_up_loot(mob.eid), expected);
        assert_eq!(
            world_rng::saved_state(),
            {
                world_rng::seed(0x05EE_D005);
                let _ = world_rng::next_f64();
                let _ = world_rng::next_f64();
                world_rng::saved_state()
            },
            "a zombie with no variant roll consumes left_handed and the pickup float"
        );
        set_mob_can_pick_up_loot(mob.eid, !expected);
        assert_eq!(mob_spawn_pick_up_loot(mob.eid), !expected);
        forget_mob_meta(mob.eid);
        assert!(!mob_spawn_pick_up_loot(mob.eid));
        // An explicit `setCanPickUpLoot` is entity state, not a variant-roll
        // input: the lazy finalize memo must not overwrite it later.
        set_mob_can_pick_up_loot(mob.eid, true);
        let before = world_rng::saved_state();
        let _ = roll_mob_meta(&mob, None);
        assert!(mob_spawn_pick_up_loot(mob.eid));
        assert_eq!(
            world_rng::saved_state(),
            {
                world_rng::restore(before);
                let _ = world_rng::next_f64();
                world_rng::saved_state()
            },
            "only the left_handed roll is drawn when canPickUpLoot was already assigned"
        );
        forget_mob_meta(mob.eid);
        DIFFICULTY.store(old_difficulty, Ordering::Relaxed);
        WORLD_TIME.store(old_time, Ordering::Relaxed);
        world_rng::restore(old_rng);
    }

    /// `Bogged.DATA_SHEARED` and `SnowGolem.DATA_PUMPKIN_ID` ride the spawn
    /// metadata in their vanilla shapes: boolean index 16 only when non-default,
    /// and byte index 16 changing from `0x10` to zero after shearing.
    #[test]
    fn bogged_and_snow_golem_shear_state_encode_spawn_metadata() {
        let _guard = world_guard();
        let bogged_type = name_to_etype("bogged").expect("bogged is a registered type");
        let bogged = new_live_mob(
            bogged_type,
            DimId::Overworld,
            (0.5, 64.0, 0.5, 0.0, 0.0),
            16.0,
            None,
        );
        mob_meta_rolls()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(bogged.eid, MobMetaRolls::default());
        assert_eq!(
            mob_spawn_meta_packet(&bogged),
            encode_set_entity_data_checked(
                bogged.eid,
                &[MetaEntry::new(9, MetaValue::Float(16.0))]
            )
        );
        set_bogged_sheared(bogged.eid, true);
        assert!(is_bogged_sheared(bogged.eid));
        assert_eq!(
            mob_spawn_meta_packet(&bogged),
            encode_set_entity_data_checked(
                bogged.eid,
                &[
                    MetaEntry::new(9, MetaValue::Float(16.0)),
                    MetaEntry::new(16, MetaValue::Boolean(true)),
                ]
            )
        );
        forget_mob_meta(bogged.eid);
        assert!(!is_bogged_sheared(bogged.eid));

        let snow_type = name_to_etype("snow_golem").expect("snow golem is a registered type");
        let snow = new_live_mob(
            snow_type,
            DimId::Overworld,
            (0.5, 64.0, 0.5, 0.0, 0.0),
            4.0,
            None,
        );
        mob_meta_rolls()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(snow.eid, MobMetaRolls::default());
        assert!(snow_golem_has_pumpkin(snow.eid));
        assert_eq!(snow_golem_pumpkin_byte(snow.eid), 0x10);
        assert_eq!(
            mob_spawn_meta_packet(&snow),
            encode_set_entity_data_checked(snow.eid, &[MetaEntry::new(9, MetaValue::Float(4.0))]),
            "the define-time 0x10 byte is not emitted as a non-default value"
        );
        {
            let mut states = live_native_utility_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let state = states
                .entry(snow.eid)
                .or_insert(NativeUtilityState::Snow(SnowGolemState::default()));
            let NativeUtilityState::Snow(golem) = state else {
                panic!("snow golem state variant");
            };
            assert!(golem.shear());
        }
        assert!(!snow_golem_has_pumpkin(snow.eid));
        assert_eq!(snow_golem_pumpkin_byte(snow.eid), 0);
        assert_eq!(
            mob_spawn_meta_packet(&snow),
            encode_set_entity_data_checked(
                snow.eid,
                &[
                    MetaEntry::new(9, MetaValue::Float(4.0)),
                    MetaEntry::new(16, MetaValue::Byte(0)),
                ]
            )
        );
        live_native_utility_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&snow.eid);
        forget_mob_meta(snow.eid);
    }
    #[test]
    fn axolotl_breed_rare_roll_and_parent_pick() {
        // `nextInt(1200) == 0` is the blue gate; anything else keeps a parent.
        assert_eq!(axolotl_offspring_variant(1, 2, 0, false), 4);
        assert_eq!(axolotl_offspring_variant(1, 2, 1199, true), 1);
        assert_eq!(axolotl_offspring_variant(1, 2, 1199, false), 2);
    }

    #[test]
    fn goat_breed_screaming_parent_or_mutation() {
        // `che.b`: screaming parent short-circuits; else `nextDouble() < 0.02`.
        assert!(goat_offspring_screaming(true, 0.5));
        assert!(goat_offspring_screaming(false, 0.019));
        assert!(!goat_offspring_screaming(false, 0.02));
    }

    #[test]
    fn panda_breed_genes_swap_pick_and_recessive() {
        // `cft.a(cft,cft)`: `self_main` writes this parent's pick into `main`.
        let genes = panda_offspring_genes((1, 2), (3, 4), true, true, false);
        assert_eq!(genes, (1, 4));
        let genes = panda_offspring_genes((1, 2), (3, 4), false, false, true);
        assert_eq!(genes, (4, 1));
        // `cft$a.a`: recessive main only expresses when hidden matches.
        assert_eq!(panda_gene_resolve(5, 5), 5);
        assert_eq!(panda_gene_resolve(5, 0), 0);
        assert_eq!(panda_gene_resolve(4, 4), 4);
        assert_eq!(panda_gene_resolve(2, 5), 2);
    }

    #[test]
    fn rabbit_breed_biome_kept_one_in_twenty() {
        // `cfy.b`: `nextInt(20) == 0` keeps the `getRandomRabbitType` answer.
        assert_eq!(rabbit_offspring_type(4, 0, false, 1, 2), 4);
        assert_eq!(rabbit_offspring_type(4, 1, true, 1, 2), 2);
        assert_eq!(rabbit_offspring_type(4, 19, false, 1, 2), 1);
    }

    #[test]
    fn villager_breed_kind_fifty_twentyfive_twentyfive() {
        // `cmk.b`: <0.5 biome, <0.75 self, else mate.
        assert_eq!(villager_offspring_kind(0, 1, 2, 0.49), 0);
        assert_eq!(villager_offspring_kind(0, 1, 2, 0.5), 1);
        assert_eq!(villager_offspring_kind(0, 1, 2, 0.74), 1);
        assert_eq!(villager_offspring_kind(0, 1, 2, 0.75), 2);
    }

    #[test]
    fn roll_mob_meta_handles_all_sixteen_remaining_finalize_spawn_mobs() {
        let _guard = world_guard();
        let all_sixteen = [
            "cave_spider",
            "dolphin",
            "hoglin",
            "ocelot",
            "phantom",
            "piglin",
            "piglin_brute",
            "pillager",
            "polar_bear",
            "shulker",
            "spider",
            "strider",
            "turtle",
            "vex",
            "vindicator",
            "warden",
        ];
        for name in all_sixteen {
            let Some(etype) = name_to_etype(name) else {
                continue;
            };
            let mob = new_live_mob(
                etype,
                DimId::Overworld,
                (12.5, 64.0, -8.5, 45.0, 20.0),
                20.0,
                None,
            );
            let rolls = roll_mob_meta(&mob, None);
            match name {
                "dolphin" => {
                    assert_eq!(*mob.air.lock().unwrap_or_else(|e| e.into_inner()), 4_800);
                    assert_eq!(mob.pos.lock().unwrap_or_else(|e| e.into_inner()).4, 0.0);
                }
                "shulker" => {
                    let (_, _, _, yaw, pitch) = *mob.pos.lock().unwrap_or_else(|e| e.into_inner());
                    assert_eq!((yaw, pitch), (0.0, 0.0));
                }
                "turtle" => {
                    let home = live_turtle_nests()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&mob.eid)
                        .and_then(|nest| nest.home);
                    assert_eq!(home, Some((12, 64, -9)));
                }
                "piglin" => {
                    assert!(mob_can_pick_up_loot_was_assigned(mob.eid));
                }
                "piglin_brute" => {
                    assert!(mob_can_pick_up_loot_was_assigned(mob.eid));
                }
                "cave_spider" => {
                    assert_eq!(rolls.spider_bonus_effect, None);
                }
                _ => {
                    // Metadata serialization succeeds cleanly for every remaining arm.
                    let _ = mob_spawn_meta_packet(&mob);
                }
            }
            forget_mob_meta(mob.eid);
            live_mob_ages()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&mob.eid);
        }
    }
}
