// SPDX-License-Identifier: LGPL-3.0-or-later
// Shared `StoreGuard<S, T>` projection and unified `WorldRuntimeStore`.
//
// `StoreGuard<S, T>` provides safe, zero-`unsafe` field-projected `Deref`/`DerefMut`
// access into any unified `OnceLock<Mutex<S>>` store (`WorldRuntimeStore`,
// `EntitySideStore`, `PlayerSessionStore`), eliminating both per-store guard
// duplication and thousands of `.lock_unpoison()` chains.
//
// `WorldRuntimeStore` owns 27 world-scoped transient entity lists and
// coordinate-indexed tick registries behind a single resettable root so world
// reload (`clear_all`) and test isolation (`WorldStateSnapshot`) can never leak
// stale world state across sessions.
use super::*;
/// Ergonomic, zero-cost, lock-free accessors for `std::sync::atomic::Atomic*`
/// scalars using `Ordering::Relaxed` (independent flags/counters on `Client`
/// and `Mob` that have no cross-field critical section).
pub(crate) trait AtomicVal<T: Copy + Default> {
    fn get(&self) -> T;
    fn set(&self, val: T);
    fn swap_val(&self, val: T) -> T;
    fn update_pair(&self, f: impl FnMut(T) -> T) -> (T, T);
    #[inline]
    fn update_val(&self, f: impl FnMut(T) -> T) -> T {
        self.update_pair(f).1
    }
    #[inline]
    fn update_prev(&self, f: impl FnMut(T) -> T) -> T {
        self.update_pair(f).0
    }
}

macro_rules! impl_atomic_val {
    ($($atomic:ty => $prim:ty),+ $(,)?) => {
        $(
            impl AtomicVal<$prim> for $atomic {
                #[inline]
                fn get(&self) -> $prim {
                    self.load(std::sync::atomic::Ordering::Relaxed)
                }
                #[inline]
                fn set(&self, val: $prim) {
                    self.store(val, std::sync::atomic::Ordering::Relaxed);
                }
                #[inline]
                fn swap_val(&self, val: $prim) -> $prim {
                    self.swap(val, std::sync::atomic::Ordering::Relaxed)
                }
                #[inline]
                fn update_pair(&self, mut f: impl FnMut($prim) -> $prim) -> ($prim, $prim) {
                    let mut next = <$prim>::default();
                    let prev = match self.fetch_update(
                        std::sync::atomic::Ordering::Relaxed,
                        std::sync::atomic::Ordering::Relaxed,
                        |old| {
                            let n = f(old);
                            next = n;
                            Some(n)
                        },
                    ) {
                        Ok(prev) | Err(prev) => prev,
                    };
                    (prev, next)
                }
            }
        )+
    };
}

impl_atomic_val!(
    std::sync::atomic::AtomicBool => bool,
    std::sync::atomic::AtomicU8 => u8,
    std::sync::atomic::AtomicI16 => i16,
    std::sync::atomic::AtomicI32 => i32,
    std::sync::atomic::AtomicI64 => i64,
);

/// Safe field-projected mutable guard into any locked struct or unified store.
pub(crate) struct StoreGuard<'a, S: 'a, T: 'a> {
    guard: std::sync::MutexGuard<'a, S>,
    get: fn(&S) -> &T,
    get_mut: fn(&mut S) -> &mut T,
}

impl<'a, S: 'a, T: 'a> StoreGuard<'a, S, T> {
    #[inline]
    pub(crate) fn new(
        guard: std::sync::MutexGuard<'a, S>,
        get: fn(&S) -> &T,
        get_mut: fn(&mut S) -> &mut T,
    ) -> Self {
        Self {
            guard,
            get,
            get_mut,
        }
    }
}

impl<S, T> std::ops::Deref for StoreGuard<'_, S, T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        (self.get)(&self.guard)
    }
}

impl<S, T> std::ops::DerefMut for StoreGuard<'_, S, T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        (self.get_mut)(&mut self.guard)
    }
}

impl<S, T: std::fmt::Debug> std::fmt::Debug for StoreGuard<'_, S, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(f)
    }
}

macro_rules! store_accessors {
    ($store_ty:ty, $lock_fn:ident; $( $vis:vis fn $fn_name:ident -> $field:ident : $ty:ty ; )*) => {
        $(
            #[inline]
            $vis fn $fn_name() -> $crate::StoreGuard<'static, $store_ty, $ty> {
                $crate::StoreGuard::new($lock_fn(), |s| &s.$field, |s| &mut s.$field)
            }
        )*
    };
}

/// Zero-allocation typed-bucket map replacing legacy `HashMap<String, V>` stores
/// keyed by `"e:{eid}"`, `"e:m:{eid}"`, `"d:{eid}"`, and `"p:{name}"`.
///
/// Mob/drop/mob-attr keys live in FxHash [`EntityIntMap`] buckets (zero heap
/// allocation, single-multiply hash), player keys live in a `HashMap<String, V>`
/// with zero-alloc `&str` lookup, and legacy string keys dispatch on the stack
/// via prefix stripping with zero heap allocation on lookups.
#[derive(Clone, Debug)]
pub(crate) struct EntityKeyMap<V> {
    entities: EntityIntMap<V>,
    mob_attrs: EntityIntMap<V>,
    drops: EntityIntMap<V>,
    players: HashMap<String, V>,
    other: HashMap<String, V>,
}

impl<V> Default for EntityKeyMap<V> {
    fn default() -> Self {
        Self {
            entities: EntityIntMap::default(),
            mob_attrs: EntityIntMap::default(),
            drops: EntityIntMap::default(),
            players: HashMap::new(),
            other: HashMap::new(),
        }
    }
}

pub(crate) enum ParsedEntityKey<'a> {
    Entity(i32),
    MobAttr(i32),
    Drop(i32),
    Player(&'a str),
    Other(&'a str),
}

#[inline]
pub(crate) fn parse_entity_key(key: &str) -> ParsedEntityKey<'_> {
    if let Some(rest) = key.strip_prefix("e:m:") {
        if let Ok(eid) = rest.parse::<i32>() {
            return ParsedEntityKey::MobAttr(eid);
        }
    } else if let Some(rest) = key.strip_prefix("e:") {
        if let Ok(eid) = rest.parse::<i32>() {
            return ParsedEntityKey::Entity(eid);
        }
    } else if let Some(rest) = key.strip_prefix("d:") {
        if let Ok(eid) = rest.parse::<i32>() {
            return ParsedEntityKey::Drop(eid);
        }
    } else if let Some(rest) = key.strip_prefix("p:") {
        return ParsedEntityKey::Player(rest);
    }
    ParsedEntityKey::Other(key)
}

impl<V> EntityKeyMap<V> {
    #[inline]
    pub(crate) fn get_entity(&self, eid: i32) -> Option<&V> {
        self.entities.get(&eid)
    }

    #[inline]
    pub(crate) fn get_entity_mut(&mut self, eid: i32) -> Option<&mut V> {
        self.entities.get_mut(&eid)
    }

    #[inline]
    pub(crate) fn insert_entity(&mut self, eid: i32, value: V) -> Option<V> {
        self.entities.insert(eid, value)
    }

    #[inline]
    pub(crate) fn remove_entity(&mut self, eid: i32) -> Option<V> {
        self.entities.remove(&eid)
    }

    #[inline]
    pub(crate) fn entry_entity_or_insert_with(
        &mut self,
        eid: i32,
        f: impl FnOnce() -> V,
    ) -> &mut V {
        self.entities.entry(eid).or_insert_with(f)
    }

    #[inline]
    pub(crate) fn entry_entity_or_default(&mut self, eid: i32) -> &mut V
    where
        V: Default,
    {
        self.entities.entry(eid).or_default()
    }

    #[inline]
    pub(crate) fn insert_mob_attr(&mut self, eid: i32, value: V) -> Option<V> {
        self.mob_attrs.insert(eid, value)
    }

    #[inline]
    pub(crate) fn remove_mob_all(&mut self, eid: i32) -> (Option<V>, Option<V>) {
        (self.entities.remove(&eid), self.mob_attrs.remove(&eid))
    }

    #[inline]
    pub(crate) fn get_player(&self, name: &str) -> Option<&V> {
        self.players.get(name)
    }

    #[inline]
    pub(crate) fn get(&self, key: &str) -> Option<&V> {
        match parse_entity_key(key) {
            ParsedEntityKey::Entity(eid) => self.entities.get(&eid),
            ParsedEntityKey::MobAttr(eid) => self.mob_attrs.get(&eid),
            ParsedEntityKey::Drop(eid) => self.drops.get(&eid),
            ParsedEntityKey::Player(name) => self.players.get(name),
            ParsedEntityKey::Other(raw) => self.other.get(raw),
        }
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        match parse_entity_key(key) {
            ParsedEntityKey::Entity(eid) => self.entities.get_mut(&eid),
            ParsedEntityKey::MobAttr(eid) => self.mob_attrs.get_mut(&eid),
            ParsedEntityKey::Drop(eid) => self.drops.get_mut(&eid),
            ParsedEntityKey::Player(name) => self.players.get_mut(name),
            ParsedEntityKey::Other(raw) => self.other.get_mut(raw),
        }
    }

    #[inline]
    pub(crate) fn insert(&mut self, key: impl AsRef<str>, value: V) -> Option<V> {
        match parse_entity_key(key.as_ref()) {
            ParsedEntityKey::Entity(eid) => self.entities.insert(eid, value),
            ParsedEntityKey::MobAttr(eid) => self.mob_attrs.insert(eid, value),
            ParsedEntityKey::Drop(eid) => self.drops.insert(eid, value),
            ParsedEntityKey::Player(name) => self.players.insert(name.to_owned(), value),
            ParsedEntityKey::Other(raw) => self.other.insert(raw.to_owned(), value),
        }
    }

    #[inline]
    pub(crate) fn remove(&mut self, key: &str) -> Option<V> {
        match parse_entity_key(key) {
            ParsedEntityKey::Entity(eid) => self.entities.remove(&eid),
            ParsedEntityKey::MobAttr(eid) => self.mob_attrs.remove(&eid),
            ParsedEntityKey::Drop(eid) => self.drops.remove(&eid),
            ParsedEntityKey::Player(name) => self.players.remove(name),
            ParsedEntityKey::Other(raw) => self.other.remove(raw),
        }
    }

    #[inline]
    pub(crate) fn entry_or_default(&mut self, key: &str) -> &mut V
    where
        V: Default,
    {
        self.entry_or_insert_with(key, V::default)
    }

    #[inline]
    pub(crate) fn entry_or_insert_with(&mut self, key: &str, f: impl FnOnce() -> V) -> &mut V {
        match parse_entity_key(key) {
            ParsedEntityKey::Entity(eid) => self.entities.entry(eid).or_insert_with(f),
            ParsedEntityKey::MobAttr(eid) => self.mob_attrs.entry(eid).or_insert_with(f),
            ParsedEntityKey::Drop(eid) => self.drops.entry(eid).or_insert_with(f),
            ParsedEntityKey::Player(name) => self.players.entry(name.to_owned()).or_insert_with(f),
            ParsedEntityKey::Other(raw) => self.other.entry(raw.to_owned()).or_insert_with(f),
        }
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.entities.is_empty()
            && self.mob_attrs.is_empty()
            && self.drops.is_empty()
            && self.players.is_empty()
            && self.other.is_empty()
    }
}

#[cfg(test)]
mod entity_key_map_test_ext {
    use super::*;

    impl<V> EntityKeyMap<V> {
        pub(crate) fn clear(&mut self) {
            self.entities.clear();
            self.mob_attrs.clear();
            self.drops.clear();
            self.players.clear();
            self.other.clear();
        }
        pub(crate) fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
            self.entities
                .values_mut()
                .chain(self.mob_attrs.values_mut())
                .chain(self.drops.values_mut())
                .chain(self.players.values_mut())
                .chain(self.other.values_mut())
        }

        pub(crate) fn retain_values(&mut self, mut f: impl FnMut(&mut V) -> bool) {
            self.entities.retain(|_, v| f(v));
            self.mob_attrs.retain(|_, v| f(v));
            self.drops.retain(|_, v| f(v));
            self.players.retain(|_, v| f(v));
            self.other.retain(|_, v| f(v));
        }

        pub(crate) fn contains_key(&self, key: &str) -> bool {
            self.get(key).is_some()
        }
    }
}

/// Dimension-keyed wrapper over [`tick_queue::TickQueue`] so Overworld, Nether,
/// End, and datapack dimensions share one uniform scheduler surface and reset
/// atomically with [`WorldRuntimeStore::clear_all`].
#[derive(Default)]
pub(crate) struct DimTickQueues {
    by_dim: HashMap<DimId, tick_queue::TickQueue>,
}

impl DimTickQueues {
    #[inline]
    pub(crate) fn queue_mut(&mut self, dim: DimId) -> &mut tick_queue::TickQueue {
        self.by_dim.entry(dim).or_insert_with(tick_queue::TickQueue::new)
    }

    #[inline]
    pub(crate) fn schedule(&mut self, dim: DimId, pos: BlockPos, delay: usize) {
        self.queue_mut(dim).schedule(pos, delay);
    }

    #[inline]
    pub(crate) fn cancel(&mut self, dim: DimId, pos: BlockPos) {
        if let Some(q) = self.by_dim.get_mut(&dim) {
            q.cancel(pos);
        }
    }

    #[inline]
    pub(crate) fn promote(&mut self, dim: DimId, pos: BlockPos) {
        if let Some(q) = self.by_dim.get_mut(&dim) {
            q.promote(pos);
        }
    }

    #[inline]
    pub(crate) fn due(&mut self, dim: DimId) -> Vec<BlockPos> {
        self.by_dim.get_mut(&dim).map(|q| q.due()).unwrap_or_default()
    }

    #[inline]
    pub(crate) fn is_empty(&self, dim: DimId) -> bool {
        self.by_dim.get(&dim).is_none_or(|q| q.is_empty())
    }
}

#[cfg(test)]
mod dim_tick_queues_test_ext {
    use super::*;

    impl DimTickQueues {
        pub(crate) fn take_dim(&mut self, dim: DimId) -> tick_queue::TickQueue {
            self.by_dim
                .remove(&dim)
                .unwrap_or_else(tick_queue::TickQueue::new)
        }

        pub(crate) fn restore_dim(&mut self, dim: DimId, q: tick_queue::TickQueue) {
            self.by_dim.insert(dim, q);
        }
    }
}

/// Single authoritative owner of 31 world-scoped transient entity lists,
/// dimension-agnostic coordinate-indexed tick registries, and per-dimension
/// fluid/hopper tick queues.
#[derive(Default)]
pub(crate) struct WorldRuntimeStore {
    pub(crate) lightning_rods: HashSet<DimBlockPos>,
    pub(crate) detector_rails: HashSet<DimBlockPos>,
    pub(crate) sculk_sensor_frequencies: HashMap<DimBlockPos, u8>,
    pub(crate) brewing_sleep: HashMap<DimBlockPos, u128>,
    pub(crate) hopper_marks: HashMap<(DimId, BlockPos), HopperMark>,
    pub(crate) live_incubations: HashMap<(DimId, BlockPos), IncubationState>,
    pub(crate) active_tripwires: ActiveTripwireSet,
    pub(crate) spawned_creature_chunks: HashSet<DimChunkKey>,
    pub(crate) crops: HashMap<DimBlockPos, u8>,
    pub(crate) bolts: Vec<(i32, i32)>,
    pub(crate) evoker_fangs: Vec<(i32, i32)>,
    pub(crate) fireworks: Vec<Firework>,
    pub(crate) snowballs: Vec<Snowball>,
    pub(crate) mob_projectiles: Vec<LiveMobProjectile>,
    pub(crate) dragon_clouds: Vec<LiveDragonBreath>,
    pub(crate) potion_projectiles: Vec<LivePotionProjectile>,
    pub(crate) potion_clouds: Vec<LivePotionCloud>,
    pub(crate) raid_pending_deaths: Vec<PendingRaidDeath>,
    pub(crate) anvil_block_ticks_authoritative: HashSet<DimChunkKey>,
    pub(crate) anvil_fluid_ticks_authoritative: HashSet<DimChunkKey>,
    pub(crate) destroyed_block_entity_payloads: DestroyedBlockEntityPayloads,
    pub(crate) death_slot_hints: DeathSlotHintTable,
    pub(crate) live_map_states: HashMap<i64, MapState>,
    pub(crate) hoppers: HashSet<DimBlockPos>,
    pub(crate) waters: HashSet<DimBlockPos>,
    pub(crate) lavas: HashSet<DimBlockPos>,
    pub(crate) hopper_queues: DimTickQueues,
    pub(crate) water_queues: DimTickQueues,
    pub(crate) lava_queues: DimTickQueues,
    pub(crate) trapped_chest_power: HashMap<DimBlockPos, u8>,
    pub(crate) light_reveals: HashMap<DimId, Vec<Position>>,
    pub(crate) hopper_sleep: HopperSleepMap,
    pub(crate) furnace_due_queue: tick_queue::DueMachineQueue<DimBlockPos>,
}

pub(crate) static WORLD_RUNTIME: OnceLock<Mutex<WorldRuntimeStore>> = OnceLock::new();

#[inline]
pub(crate) fn world_runtime() -> std::sync::MutexGuard<'static, WorldRuntimeStore> {
    WORLD_RUNTIME
        .get_or_init(Mutex::default)
        .lock_unpoison()
}

impl WorldRuntimeStore {
    /// Reset every world-scoped transient entity list and tick registry on
    /// world load/reload.
    pub(crate) fn clear_all(&mut self) {
        *self = Self::default();
    }
}

store_accessors! {
    WorldRuntimeStore, world_runtime;
    pub(crate) fn lightning_rods -> lightning_rods: HashSet<DimBlockPos>;
    pub(crate) fn w1_detector_rails -> detector_rails: HashSet<DimBlockPos>;
    pub(crate) fn sculk_sensor_frequencies -> sculk_sensor_frequencies: HashMap<DimBlockPos, u8>;
    pub(crate) fn brewing_sleep -> brewing_sleep: HashMap<DimBlockPos, u128>;
    pub(crate) fn hopper_marks -> hopper_marks: HashMap<(DimId, BlockPos), HopperMark>;
    pub(crate) fn live_incubations -> live_incubations: HashMap<(DimId, BlockPos), IncubationState>;
    pub(crate) fn active_tripwires -> active_tripwires: ActiveTripwireSet;
    pub(crate) fn spawned_creature_chunks -> spawned_creature_chunks: HashSet<DimChunkKey>;
    pub(crate) fn crops -> crops: HashMap<DimBlockPos, u8>;
    pub(crate) fn bolts -> bolts: Vec<(i32, i32)>;
    pub(crate) fn w1_evoker_fangs -> evoker_fangs: Vec<(i32, i32)>;
    pub(crate) fn fireworks -> fireworks: Vec<Firework>;
    pub(crate) fn snowballs -> snowballs: Vec<Snowball>;
    pub(crate) fn live_mob_projectiles -> mob_projectiles: Vec<LiveMobProjectile>;
    pub(crate) fn live_dragon_clouds -> dragon_clouds: Vec<LiveDragonBreath>;
    pub(crate) fn live_potion_projectiles -> potion_projectiles: Vec<LivePotionProjectile>;
    pub(crate) fn live_potion_clouds -> potion_clouds: Vec<LivePotionCloud>;
    pub(crate) fn live_raid_pending_deaths -> raid_pending_deaths: Vec<PendingRaidDeath>;
    pub(crate) fn anvil_block_ticks_authoritative -> anvil_block_ticks_authoritative: HashSet<DimChunkKey>;
    pub(crate) fn anvil_fluid_ticks_authoritative -> anvil_fluid_ticks_authoritative: HashSet<DimChunkKey>;
    pub(crate) fn destroyed_block_entity_payloads -> destroyed_block_entity_payloads: DestroyedBlockEntityPayloads;
    pub(crate) fn death_slot_hints -> death_slot_hints: DeathSlotHintTable;
    pub(crate) fn live_map_states -> live_map_states: HashMap<i64, MapState>;
    pub(crate) fn hoppers -> hoppers: HashSet<DimBlockPos>;
    pub(crate) fn waters -> waters: HashSet<DimBlockPos>;
    pub(crate) fn lavas -> lavas: HashSet<DimBlockPos>;
    pub(crate) fn hopper_queues -> hopper_queues: DimTickQueues;
    pub(crate) fn water_queues -> water_queues: DimTickQueues;
    pub(crate) fn lava_queues -> lava_queues: DimTickQueues;
    pub(crate) fn trapped_chest_power_map -> trapped_chest_power: HashMap<DimBlockPos, u8>;
    pub(crate) fn light_reveals -> light_reveals: HashMap<DimId, Vec<Position>>;
    pub(crate) fn hopper_sleep -> hopper_sleep: HopperSleepMap;
    pub(crate) fn furnace_due_queue -> furnace_due_queue: tick_queue::DueMachineQueue<DimBlockPos>;
}

#[cfg(test)]
mod world_runtime_store_tests {
    use super::*;

    #[test]
    fn clear_all_resets_world_transient_and_coord_registries() {
        let mut store = WorldRuntimeStore::default();
        let pos = (DimId::Overworld, 10, 64, -5);
        store.lightning_rods.insert(pos);
        store.detector_rails.insert(pos);
        store.sculk_sensor_frequencies.insert(pos, 7);
        store.brewing_sleep.insert(pos, 42);
        store.spawned_creature_chunks.insert((DimId::Overworld, 1, 2));
        store.crops.insert(pos, 3);
        store.bolts.push((1, 4));
        store.evoker_fangs.push((2, 5));
        store.anvil_block_ticks_authoritative.insert((DimId::Overworld, 0, 0));
        store.anvil_fluid_ticks_authoritative.insert((DimId::Nether, 0, 0));
        store.hoppers.insert(pos);
        store.waters.insert(pos);
        store.lavas.insert(pos);
        store.hopper_queues.schedule(DimId::Overworld, (10, 64, -5), 1);
        store.water_queues.schedule(DimId::Nether, (10, 64, -5), 1);
        store.lava_queues.schedule(DimId::End, (10, 64, -5), 1);
        store.trapped_chest_power.insert(pos, 5);
        store.light_reveals.entry(DimId::Overworld).or_default().push(Position { x: 10, y: 64, z: -5 });

        store.clear_all();
        assert!(store.lightning_rods.is_empty());
        assert!(store.detector_rails.is_empty());
        assert!(store.sculk_sensor_frequencies.is_empty());
        assert!(store.brewing_sleep.is_empty());
        assert!(store.spawned_creature_chunks.is_empty());
        assert!(store.crops.is_empty());
        assert!(store.bolts.is_empty());
        assert!(store.evoker_fangs.is_empty());
        assert!(store.anvil_block_ticks_authoritative.is_empty());
        assert!(store.anvil_fluid_ticks_authoritative.is_empty());
        assert!(store.hoppers.is_empty());
        assert!(store.waters.is_empty());
        assert!(store.lavas.is_empty());
        assert!(store.hopper_queues.is_empty(DimId::Overworld));
        assert!(store.water_queues.is_empty(DimId::Nether));
        assert!(store.lava_queues.is_empty(DimId::End));
        assert!(store.trapped_chest_power.is_empty());
        assert!(store.light_reveals.is_empty());
    }

    #[test]
    fn entity_key_map_routes_all_prefixes_without_collisions() {
        let mut map = EntityKeyMap::<i32>::default();
        map.insert_entity(42, 1);
        map.insert_mob_attr(42, 2);
        map.insert("d:42", 3);
        map.insert("p:Steve", 4);
        map.insert("custom", 5);

        assert_eq!(map.get("e:42"), Some(&1));
        assert_eq!(map.get_entity(42), Some(&1));
        assert_eq!(map.get("e:m:42"), Some(&2));
        assert_eq!(map.get("d:42"), Some(&3));
        assert_eq!(map.get_player("Steve"), Some(&4));
        assert_eq!(map.get("p:Steve"), Some(&4));
        assert_eq!(map.get("custom"), Some(&5));

        assert_eq!(map.remove_mob_all(42), (Some(1), Some(2)));
        assert_eq!(map.get("e:42"), None);
        assert_eq!(map.get("e:m:42"), None);
        assert_eq!(map.get("d:42"), Some(&3));

        map.clear();
        assert!(map.is_empty());
    }
}
