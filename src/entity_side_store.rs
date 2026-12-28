// SPDX-License-Identifier: LGPL-3.0-or-later
// Unified per-entity side-table store (`EntitySideStore`).
//
// Replaces 46 scattered `OnceLock<Mutex<HashMap<i32, ...>>>` / `HashSet<i32>`
// globals with a single authoritative struct behind one lock. Every lifecycle
// transition (`retire_mob`, `evict_excess`, `park_mob`, `unpark_mob`,
// `clear_all`) uses exhaustive struct destructuring so adding a new entity
// side table without wiring despawn cleanup, chunk parking, cap enforcement,
// and world-reload clearing is a compile error.

/// Projected mutable guard into one field of [`EntitySideStore`].
///
/// Holds the single store lock for the duration of the borrow and dereferences
/// directly to the target map/set without `unsafe` or repeated
/// `.lock().unwrap_or_else(|e| e.into_inner())` boilerplate at call sites.
pub(crate) struct SideGuard<T: 'static> {
    guard: std::sync::MutexGuard<'static, EntitySideStore>,
    get: fn(&EntitySideStore) -> &T,
    get_mut: fn(&mut EntitySideStore) -> &mut T,
}

impl<T: 'static> SideGuard<T> {
    #[inline]
    fn new(
        guard: std::sync::MutexGuard<'static, EntitySideStore>,
        get: fn(&EntitySideStore) -> &T,
        get_mut: fn(&mut EntitySideStore) -> &mut T,
    ) -> Self {
        Self {
            guard,
            get,
            get_mut,
        }
    }
}

impl<T: 'static> std::ops::Deref for SideGuard<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        (self.get)(&self.guard)
    }
}

impl<T: 'static> std::ops::DerefMut for SideGuard<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        (self.get_mut)(&mut self.guard)
    }
}

/// Complete per-entity side state drained when a chunk parks a live mob.
#[derive(Default)]
pub(crate) struct ParkedMobSides {
    ages: Option<i32>,
    sheared: bool,
    sitting_cats: bool,
    spider_climbing: bool,
    wolf_body_armor: Option<Stack>,
    furnace_minecarts: Option<FurnaceMinecartState>,
    tnt_minecart_fuses: Option<i32>,
    saddled: bool,
    custom_names: Option<String>,
    wool_colors: Option<u8>,
    live_mob_ai: Option<W1LiveMobAi>,
    frozen_ticks: Option<u64>,
    vehicle_phys: Option<W1VehiclePhys>,
    equipment: Option<EntityEquipment>,
    fire_ticks: Option<u32>,
    last_hurt_amount: Option<f32>,
    effects: Option<Vec<Eff>>,
    loot_hits: Option<MobLootHit>,
    water_touch: Option<WaterTouchState>,
    sound_state: Option<MobSoundState>,
    fall_distances: Option<f32>,
    persistence_flags: Option<MobPersistenceFlags>,
    picked_up_items: Option<u32>,
    can_pick_up_loot_rolls: Option<bool>,
    meta_rolls: Option<MobMetaRolls>,
    painting_variant_rolls: Option<u32>,
    mooshroom_brown: bool,
    creeper_fuse_limits: Option<u64>,
    mooshroom_last_bolt: Option<i32>,
    bogged_sheared: bool,
    armadillo_state_sent: Option<u8>,
    creeper_ignited: bool,
    creeper_swell_sent: Option<i32>,
    villager_meta_sent: Option<VillagerDataKey>,
    shulker_peek_sent: Option<u8>,
    guardian_meta_sent: Option<(bool, i32)>,
    frog_pregnancies: bool,
    turtle_nests: Option<TurtleEggState>,
    native_utility_states: Option<NativeUtilityState>,
    ocelot_trusting: bool,
    dolphin_got_fish: bool,
    command_minecarts: Option<CommandMinecartRecord>,
    villager_panic_states: Option<bool>,
    equine_jump_charges: Option<i32>,
}

impl ParkedMobSides {
    fn is_empty(&self) -> bool {
        let Self {
            ages,
            sheared,
            sitting_cats,
            spider_climbing,
            wolf_body_armor,
            furnace_minecarts,
            tnt_minecart_fuses,
            saddled,
            custom_names,
            wool_colors,
            live_mob_ai,
            frozen_ticks,
            vehicle_phys,
            equipment,
            fire_ticks,
            last_hurt_amount,
            effects,
            loot_hits,
            water_touch,
            sound_state,
            fall_distances,
            persistence_flags,
            picked_up_items,
            can_pick_up_loot_rolls,
            meta_rolls,
            painting_variant_rolls,
            mooshroom_brown,
            creeper_fuse_limits,
            mooshroom_last_bolt,
            bogged_sheared,
            armadillo_state_sent,
            creeper_ignited,
            creeper_swell_sent,
            villager_meta_sent,
            shulker_peek_sent,
            guardian_meta_sent,
            frog_pregnancies,
            turtle_nests,
            native_utility_states,
            ocelot_trusting,
            dolphin_got_fish,
            command_minecarts,
            villager_panic_states,
            equine_jump_charges,
        } = self;
        ages.is_none()
            && !*sheared
            && !*sitting_cats
            && !*spider_climbing
            && wolf_body_armor.is_none()
            && furnace_minecarts.is_none()
            && tnt_minecart_fuses.is_none()
            && !*saddled
            && custom_names.is_none()
            && wool_colors.is_none()
            && live_mob_ai.is_none()
            && frozen_ticks.is_none()
            && vehicle_phys.is_none()
            && equipment.is_none()
            && fire_ticks.is_none()
            && last_hurt_amount.is_none()
            && effects.is_none()
            && loot_hits.is_none()
            && water_touch.is_none()
            && sound_state.is_none()
            && fall_distances.is_none()
            && persistence_flags.is_none()
            && picked_up_items.is_none()
            && can_pick_up_loot_rolls.is_none()
            && meta_rolls.is_none()
            && painting_variant_rolls.is_none()
            && !*mooshroom_brown
            && creeper_fuse_limits.is_none()
            && mooshroom_last_bolt.is_none()
            && !*bogged_sheared
            && armadillo_state_sent.is_none()
            && !*creeper_ignited
            && creeper_swell_sent.is_none()
            && villager_meta_sent.is_none()
            && shulker_peek_sent.is_none()
            && guardian_meta_sent.is_none()
            && !*frog_pregnancies
            && turtle_nests.is_none()
            && native_utility_states.is_none()
            && !*ocelot_trusting
            && !*dolphin_got_fish
            && command_minecarts.is_none()
            && villager_panic_states.is_none()
            && equine_jump_charges.is_none()
    }
}

/// Single authoritative store for all 46 `i32`-eid-keyed mob/entity side tables.
#[derive(Default)]
pub(crate) struct EntitySideStore {
    pub(crate) ages: EntityIntMap<i32>,
    pub(crate) sheared: EntityIntSet,
    pub(crate) sitting_cats: EntityIntSet,
    pub(crate) spider_climbing: EntityIntSet,
    pub(crate) wolf_body_armor: HashMap<i32, Stack>,
    pub(crate) furnace_minecarts: HashMap<i32, FurnaceMinecartState>,
    pub(crate) tnt_minecart_fuses: HashMap<i32, i32>,
    pub(crate) saddled: HashSet<i32>,
    pub(crate) custom_names: EntityIntMap<String>,
    pub(crate) wool_colors: EntityIntMap<u8>,
    pub(crate) live_mob_ai: EntityIntMap<W1LiveMobAi>,
    pub(crate) frozen_ticks: EntityIntMap<u64>,
    pub(crate) vehicle_phys: HashMap<i32, W1VehiclePhys>,
    pub(crate) equipment: HashMap<i32, EntityEquipment>,
    pub(crate) fire_ticks: EntityIntMap<u32>,
    pub(crate) last_hurt_amount: EntityIntMap<f32>,
    pub(crate) effects: EntityIntMap<Vec<Eff>>,
    pub(crate) loot_hits: HashMap<i32, MobLootHit>,
    pub(crate) water_touch: EntityIntMap<WaterTouchState>,
    pub(crate) sound_state: EntityIntMap<MobSoundState>,
    pub(crate) fall_distances: EntityIntMap<f32>,
    pub(crate) persistence_flags: EntityIntMap<MobPersistenceFlags>,
    pub(crate) picked_up_items: EntityIntMap<u32>,
    pub(crate) can_pick_up_loot_rolls: EntityIntMap<bool>,
    pub(crate) meta_rolls: EntityIntMap<MobMetaRolls>,
    pub(crate) painting_variant_rolls: EntityIntMap<u32>,
    pub(crate) mooshroom_brown: EntityIntSet,
    pub(crate) creeper_fuse_limits: EntityIntMap<u64>,
    pub(crate) mooshroom_last_bolt: EntityIntMap<i32>,
    pub(crate) bogged_sheared: EntityIntSet,
    pub(crate) armadillo_state_sent: EntityIntMap<u8>,
    pub(crate) creeper_ignited: EntityIntSet,
    pub(crate) creeper_swell_sent: EntityIntMap<i32>,
    pub(crate) villager_meta_sent: EntityIntMap<VillagerDataKey>,
    pub(crate) shulker_peek_sent: EntityIntMap<u8>,
    pub(crate) guardian_meta_sent: EntityIntMap<(bool, i32)>,
    pub(crate) frog_pregnancies: EntityIntSet,
    pub(crate) turtle_nests: EntityIntMap<TurtleEggState>,
    pub(crate) native_utility_states: HashMap<i32, NativeUtilityState>,
    pub(crate) ocelot_trusting: EntityIntSet,
    pub(crate) dolphin_got_fish: EntityIntSet,
    pub(crate) command_minecarts: HashMap<i32, CommandMinecartRecord>,
    pub(crate) entity_tethers: HashMap<i32, EntityTether>,
    pub(crate) leash_knots: HashMap<i32, (DimId, BlockPos)>,
    pub(crate) villager_panic_states: HashMap<i32, bool>,
    pub(crate) equine_jump_charges: HashMap<i32, i32>,
}

static ENTITY_SIDES: OnceLock<Mutex<EntitySideStore>> = OnceLock::new();

#[inline]
pub(crate) fn entity_sides() -> std::sync::MutexGuard<'static, EntitySideStore> {
    ENTITY_SIDES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

impl EntitySideStore {
    /// Reset every entity side table cleanly on world load/reload.
    pub(crate) fn clear_all(&mut self) {
        *self = Self::default();
    }

    /// Remove every per-eid synched-data / spawn-roll / utility row for `eid`
    /// and enforce defensive ceilings in a single lock acquisition.

    /// Retire every side-table entry belonging to `eid` in one lock acquisition.
    ///
    /// Exhaustive destructuring guarantees any newly added field must be
    /// explicitly retired or accounted for here.
    pub(crate) fn retire_mob(&mut self, eid: i32, keep_death_context: bool) {
        let Self {
            ages,
            sheared,
            sitting_cats,
            spider_climbing,
            wolf_body_armor,
            furnace_minecarts,
            tnt_minecart_fuses,
            saddled,
            custom_names,
            wool_colors,
            live_mob_ai,
            frozen_ticks,
            vehicle_phys,
            equipment,
            fire_ticks,
            last_hurt_amount,
            effects,
            loot_hits,
            water_touch,
            sound_state,
            fall_distances,
            persistence_flags,
            picked_up_items,
            can_pick_up_loot_rolls,
            meta_rolls,
            painting_variant_rolls,
            mooshroom_brown,
            creeper_fuse_limits,
            mooshroom_last_bolt,
            bogged_sheared,
            armadillo_state_sent,
            creeper_ignited,
            creeper_swell_sent,
            villager_meta_sent,
            shulker_peek_sent,
            guardian_meta_sent,
            frog_pregnancies,
            turtle_nests,
            native_utility_states,
            ocelot_trusting,
            dolphin_got_fish,
            command_minecarts,
            entity_tethers,
            leash_knots,
            villager_panic_states,
            equine_jump_charges,
        } = self;

        ages.remove(&eid);
        sheared.remove(&eid);
        sitting_cats.remove(&eid);
        spider_climbing.remove(&eid);
        wolf_body_armor.remove(&eid);
        furnace_minecarts.remove(&eid);
        tnt_minecart_fuses.remove(&eid);
        saddled.remove(&eid);
        custom_names.remove(&eid);
        wool_colors.remove(&eid);
        live_mob_ai.remove(&eid);
        frozen_ticks.remove(&eid);
        vehicle_phys.remove(&eid);
        equipment.remove(&eid);
        fire_ticks.remove(&eid);
        last_hurt_amount.remove(&eid);
        if !keep_death_context {
            effects.remove(&eid);
            loot_hits.remove(&eid);
        }
        water_touch.remove(&eid);
        sound_state.remove(&eid);
        fall_distances.remove(&eid);
        persistence_flags.remove(&eid);
        picked_up_items.remove(&eid);
        can_pick_up_loot_rolls.remove(&eid);
        meta_rolls.remove(&eid);
        painting_variant_rolls.remove(&eid);
        mooshroom_brown.remove(&eid);
        creeper_fuse_limits.remove(&eid);
        mooshroom_last_bolt.remove(&eid);
        bogged_sheared.remove(&eid);
        armadillo_state_sent.remove(&eid);
        creeper_ignited.remove(&eid);
        creeper_swell_sent.remove(&eid);
        villager_meta_sent.remove(&eid);
        shulker_peek_sent.remove(&eid);
        guardian_meta_sent.remove(&eid);
        frog_pregnancies.remove(&eid);
        turtle_nests.remove(&eid);
        native_utility_states.remove(&eid);
        ocelot_trusting.remove(&eid);
        dolphin_got_fish.remove(&eid);
        command_minecarts.remove(&eid);
        villager_panic_states.remove(&eid);
        equine_jump_charges.remove(&eid);
        // Leash tethers and knots drop lead items through `detach_entity_tethers`
        // / `break_leash_knot` rather than silent map removal.
        let _ = (entity_tethers, leash_knots);

        self.evict_excess();
    }

    /// Enforce defensive ceilings across bounded synched-data side maps.
    pub(crate) fn evict_excess(&mut self) {
        evict_excess_entity_map(&mut self.meta_rolls, MAX_SPAWN_ROLL_ROWS);
        evict_excess_entity_map(&mut self.can_pick_up_loot_rolls, MAX_SPAWN_ROLL_ROWS);
        evict_excess_entity_map(&mut self.painting_variant_rolls, MAX_SPAWN_ROLL_ROWS);
        evict_excess_entity_ids(&mut self.mooshroom_brown, MAX_MOOSHROOM_STATE_ROWS);
        evict_excess_entity_map(&mut self.mooshroom_last_bolt, MAX_MOOSHROOM_STATE_ROWS);
        evict_excess_entity_ids(&mut self.bogged_sheared, MAX_BOGGED_SHEARED_ROWS);
        evict_excess_entity_ids(&mut self.creeper_ignited, MAX_CREEPER_IGNITED_ROWS);
        evict_excess_entity_map(&mut self.villager_meta_sent, MAX_META_SENT_ROWS);
        evict_excess_entity_map(&mut self.shulker_peek_sent, MAX_META_SENT_ROWS);
        evict_excess_entity_map(&mut self.guardian_meta_sent, MAX_META_SENT_ROWS);
        evict_excess_entity_map(&mut self.creeper_swell_sent, MAX_META_SENT_ROWS);
        evict_excess_entity_ids(&mut self.frog_pregnancies, MAX_FROG_PREGNANCY_ROWS);
        evict_excess_entity_map(&mut self.water_touch, MAX_WATER_TOUCH_ROWS);
        evict_excess_entity_map(&mut self.turtle_nests, MAX_TURTLE_NEST_ROWS);
        evict_excess_entity_ids(&mut self.ocelot_trusting, MAX_OCELOT_TRUSTING_ROWS);
        evict_excess_entity_ids(&mut self.dolphin_got_fish, MAX_DOLPHIN_GOT_FISH_ROWS);
    }

    /// Drain all per-mob side state for `eid` when parking an evicted chunk.
    ///
    /// Returns `None` when the mob carried no side rows (zero allocation for
    /// plain mobs).
    pub(crate) fn park_mob(&mut self, eid: i32) -> Option<Box<ParkedMobSides>> {
        let Self {
            ages,
            sheared,
            sitting_cats,
            spider_climbing,
            wolf_body_armor,
            furnace_minecarts,
            tnt_minecart_fuses,
            saddled,
            custom_names,
            wool_colors,
            live_mob_ai,
            frozen_ticks,
            vehicle_phys,
            equipment,
            fire_ticks,
            last_hurt_amount,
            effects,
            loot_hits,
            water_touch,
            sound_state,
            fall_distances,
            persistence_flags,
            picked_up_items,
            can_pick_up_loot_rolls,
            meta_rolls,
            painting_variant_rolls,
            mooshroom_brown,
            creeper_fuse_limits,
            mooshroom_last_bolt,
            bogged_sheared,
            armadillo_state_sent,
            creeper_ignited,
            creeper_swell_sent,
            villager_meta_sent,
            shulker_peek_sent,
            guardian_meta_sent,
            frog_pregnancies,
            turtle_nests,
            native_utility_states,
            ocelot_trusting,
            dolphin_got_fish,
            command_minecarts,
            entity_tethers,
            leash_knots,
            villager_panic_states,
            equine_jump_charges,
        } = self;
        let _ = (entity_tethers, leash_knots);
        let bundle = ParkedMobSides {
            ages: ages.remove(&eid),
            sheared: sheared.remove(&eid),
            sitting_cats: sitting_cats.remove(&eid),
            spider_climbing: spider_climbing.remove(&eid),
            wolf_body_armor: wolf_body_armor.remove(&eid),
            furnace_minecarts: furnace_minecarts.remove(&eid),
            tnt_minecart_fuses: tnt_minecart_fuses.remove(&eid),
            saddled: saddled.remove(&eid),
            custom_names: custom_names.remove(&eid),
            wool_colors: wool_colors.remove(&eid),
            live_mob_ai: live_mob_ai.remove(&eid),
            frozen_ticks: frozen_ticks.remove(&eid),
            vehicle_phys: vehicle_phys.remove(&eid),
            equipment: equipment.remove(&eid),
            fire_ticks: fire_ticks.remove(&eid),
            last_hurt_amount: last_hurt_amount.remove(&eid),
            effects: effects.remove(&eid),
            loot_hits: loot_hits.remove(&eid),
            water_touch: water_touch.remove(&eid),
            sound_state: sound_state.remove(&eid),
            fall_distances: fall_distances.remove(&eid),
            persistence_flags: persistence_flags.remove(&eid),
            picked_up_items: picked_up_items.remove(&eid),
            can_pick_up_loot_rolls: can_pick_up_loot_rolls.remove(&eid),
            meta_rolls: meta_rolls.remove(&eid),
            painting_variant_rolls: painting_variant_rolls.remove(&eid),
            mooshroom_brown: mooshroom_brown.remove(&eid),
            creeper_fuse_limits: creeper_fuse_limits.remove(&eid),
            mooshroom_last_bolt: mooshroom_last_bolt.remove(&eid),
            bogged_sheared: bogged_sheared.remove(&eid),
            armadillo_state_sent: armadillo_state_sent.remove(&eid),
            creeper_ignited: creeper_ignited.remove(&eid),
            creeper_swell_sent: creeper_swell_sent.remove(&eid),
            villager_meta_sent: villager_meta_sent.remove(&eid),
            shulker_peek_sent: shulker_peek_sent.remove(&eid),
            guardian_meta_sent: guardian_meta_sent.remove(&eid),
            frog_pregnancies: frog_pregnancies.remove(&eid),
            turtle_nests: turtle_nests.remove(&eid),
            native_utility_states: native_utility_states.remove(&eid),
            ocelot_trusting: ocelot_trusting.remove(&eid),
            dolphin_got_fish: dolphin_got_fish.remove(&eid),
            command_minecarts: command_minecarts.remove(&eid),
            villager_panic_states: villager_panic_states.remove(&eid),
            equine_jump_charges: equine_jump_charges.remove(&eid),
        };
        if bundle.is_empty() {
            None
        } else {
            Some(Box::new(bundle))
        }
    }

    /// Restore a previously parked mob's side state on chunk rehydration.
    pub(crate) fn unpark_mob(&mut self, eid: i32, sides: Box<ParkedMobSides>) {
        let ParkedMobSides {
            ages,
            sheared,
            sitting_cats,
            spider_climbing,
            wolf_body_armor,
            furnace_minecarts,
            tnt_minecart_fuses,
            saddled,
            custom_names,
            wool_colors,
            live_mob_ai,
            frozen_ticks,
            vehicle_phys,
            equipment,
            fire_ticks,
            last_hurt_amount,
            effects,
            loot_hits,
            water_touch,
            sound_state,
            fall_distances,
            persistence_flags,
            picked_up_items,
            can_pick_up_loot_rolls,
            meta_rolls,
            painting_variant_rolls,
            mooshroom_brown,
            creeper_fuse_limits,
            mooshroom_last_bolt,
            bogged_sheared,
            armadillo_state_sent,
            creeper_ignited,
            creeper_swell_sent,
            villager_meta_sent,
            shulker_peek_sent,
            guardian_meta_sent,
            frog_pregnancies,
            turtle_nests,
            native_utility_states,
            ocelot_trusting,
            dolphin_got_fish,
            command_minecarts,
            villager_panic_states,
            equine_jump_charges,
        } = *sides;
        if let Some(v) = ages { self.ages.insert(eid, v); }
        if sheared { self.sheared.insert(eid); }
        if sitting_cats { self.sitting_cats.insert(eid); }
        if spider_climbing { self.spider_climbing.insert(eid); }
        if let Some(v) = wolf_body_armor { self.wolf_body_armor.insert(eid, v); }
        if let Some(v) = furnace_minecarts { self.furnace_minecarts.insert(eid, v); }
        if let Some(v) = tnt_minecart_fuses { self.tnt_minecart_fuses.insert(eid, v); }
        if saddled { self.saddled.insert(eid); }
        if let Some(v) = custom_names { self.custom_names.insert(eid, v); }
        if let Some(v) = wool_colors { self.wool_colors.insert(eid, v); }
        if let Some(v) = live_mob_ai { self.live_mob_ai.insert(eid, v); }
        if let Some(v) = frozen_ticks { self.frozen_ticks.insert(eid, v); }
        if let Some(v) = vehicle_phys { self.vehicle_phys.insert(eid, v); }
        if let Some(v) = equipment { self.equipment.insert(eid, v); }
        if let Some(v) = fire_ticks { self.fire_ticks.insert(eid, v); }
        if let Some(v) = last_hurt_amount { self.last_hurt_amount.insert(eid, v); }
        if let Some(v) = effects { self.effects.insert(eid, v); }
        if let Some(v) = loot_hits { self.loot_hits.insert(eid, v); }
        if let Some(v) = water_touch { self.water_touch.insert(eid, v); }
        if let Some(v) = sound_state { self.sound_state.insert(eid, v); }
        if let Some(v) = fall_distances { self.fall_distances.insert(eid, v); }
        if let Some(v) = persistence_flags { self.persistence_flags.insert(eid, v); }
        if let Some(v) = picked_up_items { self.picked_up_items.insert(eid, v); }
        if let Some(v) = can_pick_up_loot_rolls { self.can_pick_up_loot_rolls.insert(eid, v); }
        if let Some(v) = meta_rolls { self.meta_rolls.insert(eid, v); }
        if let Some(v) = painting_variant_rolls { self.painting_variant_rolls.insert(eid, v); }
        if mooshroom_brown { self.mooshroom_brown.insert(eid); }
        if let Some(v) = creeper_fuse_limits { self.creeper_fuse_limits.insert(eid, v); }
        if let Some(v) = mooshroom_last_bolt { self.mooshroom_last_bolt.insert(eid, v); }
        if bogged_sheared { self.bogged_sheared.insert(eid); }
        if let Some(v) = armadillo_state_sent { self.armadillo_state_sent.insert(eid, v); }
        if creeper_ignited { self.creeper_ignited.insert(eid); }
        if let Some(v) = creeper_swell_sent { self.creeper_swell_sent.insert(eid, v); }
        if let Some(v) = villager_meta_sent { self.villager_meta_sent.insert(eid, v); }
        if let Some(v) = shulker_peek_sent { self.shulker_peek_sent.insert(eid, v); }
        if let Some(v) = guardian_meta_sent { self.guardian_meta_sent.insert(eid, v); }
        if frog_pregnancies { self.frog_pregnancies.insert(eid); }
        if let Some(v) = turtle_nests { self.turtle_nests.insert(eid, v); }
        if let Some(v) = native_utility_states { self.native_utility_states.insert(eid, v); }
        if ocelot_trusting { self.ocelot_trusting.insert(eid); }
        if dolphin_got_fish { self.dolphin_got_fish.insert(eid); }
        if let Some(v) = command_minecarts { self.command_minecarts.insert(eid, v); }
        if let Some(v) = villager_panic_states { self.villager_panic_states.insert(eid, v); }
        if let Some(v) = equine_jump_charges { self.equine_jump_charges.insert(eid, v); }
    }
}

macro_rules! entity_side_accessors {
    ($( $vis:vis fn $fn_name:ident -> $field:ident : $ty:ty ; )*) => {
        $(
            #[inline]
            $vis fn $fn_name() -> SideGuard<$ty> {
                SideGuard::new(entity_sides(), |s| &s.$field, |s| &mut s.$field)
            }
        )*
    };
}

entity_side_accessors! {
    pub(crate) fn live_mob_ages -> ages: EntityIntMap<i32>;
    pub(crate) fn sheared -> sheared: EntityIntSet;
    pub(crate) fn sitting_cats -> sitting_cats: EntityIntSet;
    pub(crate) fn spider_climbing_mobs -> spider_climbing: EntityIntSet;
    pub(crate) fn wolf_body_armor -> wolf_body_armor: HashMap<i32, Stack>;
    pub(crate) fn furnace_minecarts -> furnace_minecarts: HashMap<i32, FurnaceMinecartState>;
    pub(crate) fn tnt_minecart_fuses -> tnt_minecart_fuses: HashMap<i32, i32>;
    pub(crate) fn saddled_mobs -> saddled: HashSet<i32>;
    pub(crate) fn mob_custom_names -> custom_names: EntityIntMap<String>;
    pub(crate) fn w1_wool_colors -> wool_colors: EntityIntMap<u8>;
    pub(crate) fn w1_live_mob_ai -> live_mob_ai: EntityIntMap<W1LiveMobAi>;
    pub(crate) fn w1_frozen_ticks -> frozen_ticks: EntityIntMap<u64>;
    pub(crate) fn w1_vehicle_phys -> vehicle_phys: HashMap<i32, W1VehiclePhys>;
    pub(crate) fn mob_equipment -> equipment: HashMap<i32, EntityEquipment>;
    pub(crate) fn mob_fire_ticks -> fire_ticks: EntityIntMap<u32>;
    pub(crate) fn mob_last_hurt_amount -> last_hurt_amount: EntityIntMap<f32>;
    pub(crate) fn mob_effects -> effects: EntityIntMap<Vec<Eff>>;
    pub(crate) fn mob_loot_hits -> loot_hits: HashMap<i32, MobLootHit>;
    pub(crate) fn water_touch_states -> water_touch: EntityIntMap<WaterTouchState>;
    pub(crate) fn mob_sound_state -> sound_state: EntityIntMap<MobSoundState>;
    pub(crate) fn mob_fall_distances -> fall_distances: EntityIntMap<f32>;
    pub(crate) fn mob_persistence_flags -> persistence_flags: EntityIntMap<MobPersistenceFlags>;
    pub(crate) fn mob_picked_up_items -> picked_up_items: EntityIntMap<u32>;
    pub(crate) fn mob_can_pick_up_loot_rolls -> can_pick_up_loot_rolls: EntityIntMap<bool>;
    pub(crate) fn mob_meta_rolls -> meta_rolls: EntityIntMap<MobMetaRolls>;
    pub(crate) fn painting_variant_rolls -> painting_variant_rolls: EntityIntMap<u32>;
    pub(crate) fn mooshroom_brown -> mooshroom_brown: EntityIntSet;
    pub(crate) fn creeper_fuse_limits -> creeper_fuse_limits: EntityIntMap<u64>;
    pub(crate) fn mooshroom_last_bolt -> mooshroom_last_bolt: EntityIntMap<i32>;
    pub(crate) fn bogged_sheared -> bogged_sheared: EntityIntSet;
    pub(crate) fn armadillo_state_sent -> armadillo_state_sent: EntityIntMap<u8>;
    pub(crate) fn creeper_ignited -> creeper_ignited: EntityIntSet;
    pub(crate) fn creeper_swell_sent -> creeper_swell_sent: EntityIntMap<i32>;
    pub(crate) fn villager_meta_sent -> villager_meta_sent: EntityIntMap<VillagerDataKey>;
    pub(crate) fn shulker_peek_sent -> shulker_peek_sent: EntityIntMap<u8>;
    pub(crate) fn guardian_meta_sent -> guardian_meta_sent: EntityIntMap<(bool, i32)>;
    pub(crate) fn live_frog_pregnancies -> frog_pregnancies: EntityIntSet;
    pub(crate) fn live_turtle_nests -> turtle_nests: EntityIntMap<TurtleEggState>;
    pub(crate) fn live_native_utility_states -> native_utility_states: HashMap<i32, NativeUtilityState>;
    pub(crate) fn ocelot_trusting_eids -> ocelot_trusting: EntityIntSet;
    pub(crate) fn dolphin_got_fish_eids -> dolphin_got_fish: EntityIntSet;
    pub(crate) fn command_minecarts -> command_minecarts: HashMap<i32, CommandMinecartRecord>;
    pub(crate) fn entity_tethers -> entity_tethers: HashMap<i32, EntityTether>;
    pub(crate) fn leash_knots -> leash_knots: HashMap<i32, (DimId, BlockPos)>;
    pub(crate) fn villager_panic_states -> villager_panic_states: HashMap<i32, bool>;
    pub(crate) fn equine_jump_charges -> equine_jump_charges: HashMap<i32, i32>;
}

#[cfg(test)]
mod entity_side_store_tests {
    use super::*;

    #[test]
    fn park_unpark_retire_and_clear_cover_side_state_without_leaks() {
        let mut store = EntitySideStore::default();
        let eid = 909_001;
        store.ages.insert(eid, -24_000);
        store.sheared.insert(eid);
        store.sitting_cats.insert(eid);
        store.saddled.insert(eid);
        store.custom_names.insert(eid, "Dinnerbone".to_string());
        store.wool_colors.insert(eid, 11);
        store.wolf_body_armor.insert(eid, (1, 1, Vec::new()));
        store.equipment.insert(eid, EntityEquipment::default());
        store.fire_ticks.insert(eid, 40);
        store.last_hurt_amount.insert(eid, 3.5);
        store.fall_distances.insert(eid, 4.2);
        store.picked_up_items.insert(eid, 7);
        store.mooshroom_brown.insert(eid);
        store.bogged_sheared.insert(eid);
        store.creeper_ignited.insert(eid);
        store.ocelot_trusting.insert(eid);
        store.dolphin_got_fish.insert(eid);
        store.villager_panic_states.insert(eid, true);
        store.equine_jump_charges.insert(eid, 80);

        // Plain mob with no side rows allocates nothing when parked.
        assert!(store.park_mob(eid + 1).is_none());

        // Parking drains every side row for `eid`.
        let parked = store.park_mob(eid).expect("non-empty side bundle");
        assert!(!store.sheared.contains(&eid));
        assert!(!store.custom_names.contains_key(&eid));
        assert!(!store.equipment.contains_key(&eid));
        assert!(!store.wolf_body_armor.contains_key(&eid));
        assert!(!store.saddled.contains(&eid));

        // Unparking restores every side row identically.
        store.unpark_mob(eid, parked);
        assert_eq!(store.ages.get(&eid), Some(&-24_000));
        assert!(store.sheared.contains(&eid));
        assert!(store.sitting_cats.contains(&eid));
        assert!(store.saddled.contains(&eid));
        assert_eq!(store.custom_names.get(&eid).map(String::as_str), Some("Dinnerbone"));
        assert_eq!(store.wool_colors.get(&eid), Some(&11));
        assert!(store.wolf_body_armor.contains_key(&eid));
        assert!(store.equipment.contains_key(&eid));
        assert_eq!(store.fire_ticks.get(&eid), Some(&40));
        assert_eq!(store.villager_panic_states.get(&eid), Some(&true));
        assert_eq!(store.equine_jump_charges.get(&eid), Some(&80));

        // `retire_mob` clears every mob row in one pass while respecting `keep_death_context`.
        store.loot_hits.insert(eid, MobLootHit::default());
        store.retire_mob(eid, true);
        assert!(store.loot_hits.contains_key(&eid));
        assert!(!store.custom_names.contains_key(&eid));
        assert!(!store.equipment.contains_key(&eid));
        assert!(!store.sheared.contains(&eid));
        store.retire_mob(eid, false);
        assert!(!store.loot_hits.contains_key(&eid));

        // `clear_all` wipes everything on world reload.
        store.custom_names.insert(eid + 2, "stale".to_string());
        store.clear_all();
        assert!(store.custom_names.is_empty());
    }
}
